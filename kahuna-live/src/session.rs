//! The patch that plays: analyses every new version and hands it to the engine.

use std::fs;
use std::path::Path;

use eyre::{Result, WrapErr};
use kahuna_core::io_nodes::IoNodeFactory;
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
        self.editor.update(&analyzed)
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
    use kahuna_core::dynamic::UnitRegistry;
    use kahuna_core::io_nodes::{AudioInputNode, AudioOutputNode, MidiInputNode, MidiOutputNode};
    use kahuna_core::ModuleEnv;
    use kahuna_engine::Engine;
    use kahuna_patch::analysis::AnalyzedPatch;

    use super::*;

    struct NoDevices;

    impl IoNodeFactory for NoDevices {
        fn create_midi_in(&self) -> Box<dyn MidiInputNode> {
            Box::new(Silent)
        }
        fn create_midi_out(&self) -> Box<dyn MidiOutputNode> {
            unimplemented!()
        }
        fn create_audio_in(&self) -> Box<dyn AudioInputNode> {
            unimplemented!()
        }
        fn create_audio_out(&self) -> Box<dyn AudioOutputNode> {
            unimplemented!()
        }
    }

    struct Silent;

    impl MidiInputNode for Silent {
        fn process(&mut self, _: &mut Vec<kahuna_core::MidiEvent>) {}
    }

    /// A session without units, and its engine, which has to exist for changes to be accepted.
    fn session() -> (Engine, Session<NoDevices>) {
        let env = ModuleEnv { sample_rate: 48_000, max_buffer_size: 64 };
        let empty = AnalyzedPatch { nodes: Vec::new() };
        let (engine, editor) = Engine::editable(&empty, UnitRegistry::new([]), env, NoDevices).unwrap();
        (engine, Session::new(StaticCatalog::new([]), editor))
    }

    #[test]
    fn a_valid_patch_is_handed_to_the_engine() {
        let (_engine, mut session) = session();

        session.apply_text(r#"{"nodes":[{"id":"midi_in_0","kind":"interface","interface":"midi_in"}]}"#).unwrap();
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
