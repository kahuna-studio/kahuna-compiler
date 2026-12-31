//! The patch that plays: analyses every new version and hands it to the engine.

use std::fs;
use std::path::Path;

use eyre::{Result, WrapErr};
use kahuna_core::io_nodes::IoNodeFactory;
use kahuna_core::parameters::ParameterValue;
use kahuna_engine::Editor;
use kahuna_patch::analysis::analyze;
use kahuna_patch::catalog::StaticCatalog;
use kahuna_patch::patch_graph::PatchGraph;

pub(crate) struct Session<F> {
    catalog: StaticCatalog,
    editor: Editor<F>,
}

impl<F: IoNodeFactory> Session<F> {
    pub fn new(catalog: StaticCatalog, editor: Editor<F>) -> Self {
        Self { catalog, editor }
    }

    /// On an error the engine goes on playing what it played before.
    pub fn apply(&mut self, patch: &PatchGraph) -> Result<()> {
        let analyzed = analyze(patch, &self.catalog)?;
        for warning in &analyzed.warnings {
            eprintln!("{warning}");
        }
        self.editor.update(&analyzed)
    }

    /// Sets a parameter of the patch that was applied last.
    pub fn set_parameter(&self, id: &str, value: ParameterValue) -> Result<()> {
        self.editor.set_parameter(id, value)
    }

    pub fn apply_text(&mut self, patch: &str) -> Result<()> {
        self.apply(&patch.parse().wrap_err("Cannot parse the patch")?)
    }

    pub fn apply_file(&mut self, patch_file: &Path) -> Result<()> {
        let patch = fs::read_to_string(patch_file).wrap_err_with(|| format!("Cannot read {}", patch_file.display()))?;
        self.apply_text(&patch)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use kahuna_core::dynamic::UnitRegistry;
    use kahuna_core::io_nodes::{AudioInputNode, AudioOutputNode, MidiInputNode, MidiOutputNode};
    use kahuna_core::patch::KahunaPatch;
    use kahuna_core::{MidiEvent, ModuleEnv};
    use kahuna_engine::Engine;
    use kahuna_patch::analysis::AnalyzedPatch;

    use super::*;

    /// What the outputs of an engine received.
    #[derive(Default)]
    struct Received {
        left: Vec<f32>,
        right: Vec<f32>,
        midi: usize,
        midi_released: bool,
    }

    #[derive(Clone, Default)]
    struct NoDevices(Arc<Mutex<Received>>);

    impl IoNodeFactory for NoDevices {
        fn create_midi_in(&self) -> Box<dyn MidiInputNode> {
            Box::new(Silent)
        }
        fn create_midi_out(&self) -> Box<dyn MidiOutputNode> {
            Box::new(self.clone())
        }
        fn create_audio_in(&self) -> Box<dyn AudioInputNode> {
            Box::new(Silent)
        }
        fn create_audio_out(&self) -> Box<dyn AudioOutputNode> {
            Box::new(self.clone())
        }
    }

    impl AudioOutputNode for NoDevices {
        fn process(&mut self, left: &[f32], right: &[f32]) {
            let mut received = self.0.lock().unwrap();
            received.left = left.to_vec();
            received.right = right.to_vec();
        }
    }

    impl MidiOutputNode for NoDevices {
        fn process(&mut self, events: &[MidiEvent]) {
            self.0.lock().unwrap().midi += events.len();
        }
        fn release(&mut self) {
            self.0.lock().unwrap().midi_released = true;
        }
    }

    struct Silent;

    /// A MIDI input with one note per block, and an audio input with a constant on each channel.
    impl MidiInputNode for Silent {
        fn process(&mut self, out: &mut Vec<MidiEvent>) {
            out.clear();
            out.push(MidiEvent::NoteOn { note: 60, velocity: 100 });
        }
    }

    impl AudioInputNode for Silent {
        fn process(&mut self, left: &mut [f32], right: &mut [f32]) {
            left.fill(0.25);
            right.fill(0.75);
        }
    }

    /// A session without units, and its engine, which has to exist for changes to be accepted.
    fn session() -> (Engine, Session<NoDevices>) {
        session_on(NoDevices::default())
    }

    fn session_on(devices: NoDevices) -> (Engine, Session<NoDevices>) {
        let env = ModuleEnv { sample_rate: 48_000, max_buffer_size: 64 };
        let empty = AnalyzedPatch { nodes: Vec::new(), warnings: Vec::new(), ranges: Default::default(), parameters: Vec::new() };
        let (engine, editor) = Engine::editable(&empty, UnitRegistry::new([]), env, devices.clone()).unwrap();
        (engine, Session::new(StaticCatalog::new([]), editor))
    }

    #[test]
    fn a_valid_patch_is_handed_to_the_engine() {
        let (_engine, mut session) = session();

        session.apply_text(r#"{"nodes":[{"id":"midi_in_0","kind":"interface","interface":"midi_in"}]}"#).unwrap();
    }

    #[test]
    fn audio_input_and_midi_output_are_wired_and_a_removed_midi_output_is_released() {
        let devices = NoDevices::default();
        let (mut engine, mut session) = session_on(devices.clone());

        session
            .apply_text(
                r#"{"nodes":[
                    {"id":"midi_in_0","kind":"interface","interface":"midi_in"},
                    {"id":"midi_out_0","kind":"interface","interface":"midi_out"},
                    {"id":"audio_in_0","kind":"interface","interface":"audio_in"},
                    {"id":"audio_out_0","kind":"interface","interface":"audio_out"}
                ],"edges":[
                    {"from":"midi_in_0.midi_events","to":"midi_out_0.midi_events"},
                    {"from":"audio_in_0.right","to":"audio_out_0.left"},
                    {"from":"audio_in_0.left","to":"audio_out_0.right"}
                ]}"#,
            )
            .unwrap();
        engine.process(4);

        assert_eq!(devices.0.lock().unwrap().left, [0.75; 4]);
        assert_eq!(devices.0.lock().unwrap().right, [0.25; 4]);
        assert_eq!(devices.0.lock().unwrap().midi, 1);

        session.apply_text(r#"{"nodes":[]}"#).unwrap();
        engine.process(4);

        assert!(devices.0.lock().unwrap().midi_released);
    }

    #[test]
    fn an_analysis_error_names_the_node() {
        let (_engine, mut session) = session();

        let error = session.apply_text(r#"{"nodes":[{"id":"sine_0","kind":"module","unit":"kahuna-std/sine"}]}"#).unwrap_err();

        assert!(format!("{error:#}").contains("sine_0"), "{error:#}");
    }

    #[test]
    fn a_missing_patch_file_is_named() {
        let (_engine, mut session) = session();

        let error = session.apply_file(Path::new("/nonexistent/patch.json")).unwrap_err();

        assert!(format!("{error:#}").contains("/nonexistent/patch.json"), "{error:#}");
    }
}
