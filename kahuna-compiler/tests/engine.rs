//! The engine plays a patch with the same samples as the code generated for it, also while the patch is
//! being edited, as long as the edits don't change the sound. The fixtures are what the code generator
//! writes, compiled into this test.
//!
//! Noise units take their seeds from a counter of the process, in the order they are created. To give
//! both backends the same seeds, every rendering runs in a process of its own: the test starts itself
//! again and names the backend in an environment variable.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use kahuna_compiler::pipeline::{generate_instrument_crate, load_instrument, LoadedInstrument};
use kahuna_core::dynamic::UnitRegistry;
use kahuna_core::io_nodes::{AudioInputNode, AudioOutputNode, IoNodeFactory, MidiInputNode, MidiOutputNode};
use kahuna_core::parameters::{ParameterDescriptor, ParameterValue, PatchParameters};
use kahuna_core::patch::KahunaPatch;
use kahuna_core::{MidiEvent, ModuleEnv};
use kahuna_engine::{Editor, Engine, MAX_PENDING_UPDATES};
use kahuna_patch::analysis::{analyze, AnalyzedPatch, Behavior, MergeMode};

include!("fixtures/registry/kahuna-std.rs");

mod golden_synth {
    include!("fixtures/instruments/golden-synth/expected-patch.rs");
}

mod engine_features {
    include!("fixtures/instruments/engine-features/expected-patch.rs");
}

const ENV: ModuleEnv = ModuleEnv { sample_rate: 48_000, max_buffer_size: 256 };
const BACKEND_VARIABLE: &str = "KAHUNA_TEST_BACKEND";
const OUTPUT_VARIABLE: &str = "KAHUNA_TEST_OUTPUT";

/// A compiled fixture: the patch, its parameters and what is known about them.
type BuildGenerated = fn(&dyn IoNodeFactory) -> Generated;

struct Generated {
    patch: Box<dyn KahunaPatch>,
    parameters: PatchParameters,
    descriptors: &'static [ParameterDescriptor],
}

fn golden_synth_patch(factory: &dyn IoNodeFactory) -> Generated {
    let (patch, parameters) = golden_synth::Patch::new(ENV.sample_rate, ENV.max_buffer_size, factory);
    Generated { patch: Box::new(patch), parameters, descriptors: golden_synth::PARAMETERS }
}

fn engine_features_patch(factory: &dyn IoNodeFactory) -> Generated {
    let (patch, parameters) = engine_features::Patch::new(ENV.sample_rate, ENV.max_buffer_size, factory);
    Generated { patch: Box::new(patch), parameters, descriptors: engine_features::PARAMETERS }
}

#[test]
fn the_engine_plays_the_golden_synth_like_the_generated_code() {
    assert_same_samples("the_engine_plays_the_golden_synth_like_the_generated_code", "golden-synth", golden_synth_patch);
}

#[test]
fn the_engine_plays_every_kind_of_node_like_the_generated_code() {
    assert_same_samples("the_engine_plays_every_kind_of_node_like_the_generated_code", "engine-features", engine_features_patch);
}

#[test]
fn a_change_of_an_unrelated_node_does_not_change_the_golden_synth() {
    assert_same_samples_while_editing("a_change_of_an_unrelated_node_does_not_change_the_golden_synth", "golden-synth", golden_synth_patch);
}

#[test]
fn a_change_of_an_unrelated_node_does_not_change_any_kind_of_node() {
    assert_same_samples_while_editing("a_change_of_an_unrelated_node_does_not_change_any_kind_of_node", "engine-features", engine_features_patch);
}

#[test]
fn a_parameter_is_heard_from_the_next_block_on() {
    let devices = Devices::default();
    let (mut engine, editor) = editable_engine("engine-features", &devices);
    // without notes only the noise sounds, which is clamped to 'clamp_high'
    let highest_sample = |engine: &mut Engine| {
        devices.audio.lock().unwrap().clear();
        engine.process(256);
        devices.audio.lock().unwrap().iter().copied().fold(f32::MIN, f32::max)
    };
    let before = highest_sample(&mut engine);

    editor.set_parameter("clamp_high", ParameterValue::Number(0.0)).unwrap();

    assert!(before > 0.0);
    assert_eq!(highest_sample(&mut engine), 0.0);
}

#[test]
fn a_parameter_the_patch_does_not_have_is_reported() {
    let devices = Devices::default();
    let (_engine, editor) = editable_engine("golden-synth", &devices);

    let unknown = editor.set_parameter("cutoff", ParameterValue::Number(1.0)).unwrap_err();
    let wrong_kind = editor.set_parameter("release", ParameterValue::Toggle(true)).unwrap_err();

    assert!(unknown.to_string().contains("no parameter 'cutoff'"), "{unknown}");
    assert!(wrong_kind.to_string().contains("'release' cannot be set"), "{wrong_kind}");
}

#[test]
fn a_changed_lane_count_starts_new_voices() {
    let devices = Devices::default();
    let (mut engine, mut editor) = editable_engine("golden-synth", &devices);
    devices.midi.lock().unwrap().push(MidiEvent::NoteOn { note: 60, velocity: 100 });
    assert!(peak_of_block(&mut engine, &devices) > 0.0);

    editor.update(&patch_of("golden-synth", |patch| patch.replace(r#""lanes": 8"#, r#""lanes": 4"#))).unwrap();

    assert_eq!(peak_of_block(&mut engine, &devices), 0.0);
}

#[test]
fn a_change_with_an_error_leaves_the_engine_playing() {
    let devices = Devices::default();
    let (mut engine, mut editor) = editable_engine("golden-synth", &devices);
    devices.midi.lock().unwrap().push(MidiEvent::NoteOn { note: 60, velocity: 100 });
    assert!(peak_of_block(&mut engine, &devices) > 0.0);
    // the analysis rejects such a patch, so it is made wrong afterwards
    let mut averaged_events = patch_of("engine-features", |patch| patch.to_string());
    let merge = averaged_events.nodes.iter_mut().find(|node| node.id == "merge_events").unwrap();
    merge.behavior = Behavior::Merge { mode: MergeMode::Average };

    let error = editor.update(&averaged_events).unwrap_err();

    assert!(format!("{error:#}").contains("cannot be averaged"), "{error:#}");
    assert!(peak_of_block(&mut engine, &devices) > 0.0);
}

#[test]
fn a_removed_audio_output_is_given_an_empty_block() {
    let devices = Devices::default();
    let (mut engine, mut editor) = editable_engine("golden-synth", &devices);
    engine.process(256);
    assert_eq!(*devices.last_block.lock().unwrap(), 256);

    editor.update(&analyze(&r#"{ "nodes": [], "edges": [] }"#.parse().unwrap(), &load_golden_synth().catalog).unwrap()).unwrap();
    engine.process(256);

    assert_eq!(*devices.last_block.lock().unwrap(), 0);
}

#[test]
fn changes_wait_for_the_engine_only_up_to_a_limit() {
    let devices = Devices::default();
    let (mut engine, mut editor) = editable_engine("golden-synth", &devices);
    let patch = patch_of("golden-synth", |patch| patch.to_string());
    for _ in 0..MAX_PENDING_UPDATES {
        editor.update(&patch).unwrap();
    }

    let error = editor.update(&patch).unwrap_err();

    assert!(error.to_string().contains("is it running?"), "{error}");
    engine.process(256);
    editor.update(&patch).unwrap();
}

#[test]
fn taking_over_a_change_neither_allocates_nor_frees() {
    let devices = Devices::default();
    let (mut engine, mut editor) = editable_engine("golden-synth", &devices);
    devices.audio.lock().unwrap().reserve(4096);
    devices.midi.lock().unwrap().push(MidiEvent::NoteOn { note: 60, velocity: 100 });
    engine.process(256);
    editor.update(&patch_of("golden-synth", |patch| patch.replace(r#""lanes": 8"#, r#""lanes": 4"#))).unwrap();

    let calls = allocator_calls(|| engine.process(256));

    assert_eq!(calls, 0);
}

#[test]
fn the_engine_features_fixture_is_what_the_generator_writes() {
    let output = output_dir("generated");

    let generated = generate_instrument_crate(&instrument_dir("engine-features"), &output).unwrap();

    let source = fs::read_to_string(generated.crate_dir.join("src/patch.rs")).unwrap();
    let fixture = fs::read_to_string(instrument_dir("engine-features").join("expected-patch.rs")).unwrap().replace("\r\n", "\n");
    assert_eq!(source, fixture, "copy the new patch.rs over expected-patch.rs if the change is intended");
    let _ = fs::remove_dir_all(output);
}

#[test]
fn a_unit_that_is_not_part_of_the_host_is_reported_with_its_node() {
    let message = engine_error("golden-synth", "unknown-unit", |patch| patch.to_string(), UnitRegistry::default());

    assert!(message.contains("node 'poly_0'") && message.contains("'kahuna-std/poly' is not part of this host"), "{message}");
}

#[test]
fn averaging_events_is_reported() {
    let message = engine_error(
        "engine-features",
        "averaged-events",
        |patch| patch.replace(r#""id": "merge_events", "kind": "merge", "mode": "sum""#, r#""id": "merge_events", "kind": "merge", "mode": "average""#),
        unit_registry(),
    );

    assert!(message.contains("merge node 'merge_events' joins events, which cannot be averaged"), "{message}");
}

/// Compares the output of the engine with the output of the generated `Patch`. `test` is the name of
/// the calling test, which is run again for each backend.
fn assert_same_samples(test: &str, instrument: &str, build_generated: BuildGenerated) {
    compare_with_generated(test, "engine", instrument, build_generated);
}

/// As [`assert_same_samples`], with an engine whose patch is edited while it plays.
fn assert_same_samples_while_editing(test: &str, instrument: &str, build_generated: BuildGenerated) {
    compare_with_generated(test, "edited-engine", instrument, build_generated);
}

fn compare_with_generated(test: &str, engine_backend: &str, instrument: &str, build_generated: BuildGenerated) {
    if let Ok(backend) = std::env::var(BACKEND_VARIABLE) {
        let samples = render(&backend, instrument, build_generated);
        let bytes = samples.iter().flat_map(|sample| sample.to_le_bytes()).collect::<Vec<_>>();
        fs::write(std::env::var(OUTPUT_VARIABLE).unwrap(), bytes).unwrap();
        return;
    }

    let generated = render_in_own_process(test, "generated");
    let engine = render_in_own_process(test, engine_backend);

    assert!(generated.iter().any(|sample| sample.abs() > 0.1), "the patch is silent, so there is nothing to compare");
    assert_eq!(engine.len(), generated.len());
    let difference = engine.iter().zip(&generated).position(|(left, right)| left.to_bits() != right.to_bits());
    assert_eq!(difference, None, "first sample that differs");
}

fn render_in_own_process(test: &str, backend: &str) -> Vec<f32> {
    let output = output_dir(&format!("{test}-{backend}.samples"));
    let run = Command::new(std::env::current_exe().unwrap())
        .args([test, "--exact"])
        .env(BACKEND_VARIABLE, backend)
        .env(OUTPUT_VARIABLE, &output)
        .output()
        .unwrap();
    assert!(run.status.success(), "rendering with the {backend} backend failed: {}", String::from_utf8_lossy(&run.stdout));

    let bytes = fs::read(&output).unwrap();
    let _ = fs::remove_file(output);
    bytes.chunks_exact(4).map(|sample| f32::from_le_bytes(sample.try_into().unwrap())).collect()
}

/// Plays chords, releases and more notes than there are voices, in blocks of different sizes.
fn render(backend: &str, instrument: &str, build_generated: BuildGenerated) -> Vec<f32> {
    let devices = Devices::default();
    let mut editor = None;
    // Built for the engines too, for its descriptors: the noise seeds must not move, so only this one
    // is created before the patch that plays.
    let descriptors = parameter_ids(instrument);
    let mut parameters = PatchParameters::default();
    let mut patch: Box<dyn KahunaPatch> = match backend {
        "generated" => {
            let generated = build_generated(&devices);
            parameters = generated.parameters;
            assert!(generated.descriptors.iter().map(|descriptor| descriptor.id).eq(descriptors.iter()));
            generated.patch
        }
        "engine" => {
            let engine = build_engine(&load(&instrument_dir(instrument), "engine"), &unit_registry(), &devices).unwrap();
            parameters = engine.parameters();
            Box::new(engine)
        }
        "edited-engine" => {
            let (engine, engine_editor) = editable_engine(instrument, &devices);
            let patches = [patch_of(instrument, with_an_unrelated_node), patch_of(instrument, str::to_string)];
            editor = Some((engine_editor, patches));
            Box::new(engine)
        }
        other => panic!("unknown backend '{other}'"),
    };

    for block in 0..400 {
        if let Some((editor, patches)) = &mut editor {
            if block % 7 == 3 {
                editor.update(&patches[(block / 7) % 2]).unwrap();
            }
        }
        for (index, value) in turns_of_block(block) {
            let Some(id) = descriptors.get(index) else { continue };
            match &editor {
                Some((editor, _)) => editor.set_parameter(id, value).unwrap(),
                None => assert!(parameters.set(index, value), "parameter '{id}' cannot be set to {value:?}"),
            }
        }
        devices.midi.lock().unwrap().extend(events_of_block(block));
        patch.process([256, 256, 17, 256, 1, 100][block % 6]);
    }

    std::mem::take(&mut *devices.audio.lock().unwrap())
}

/// The knobs that are turned before a block, by the index of the parameter.
fn turns_of_block(block: usize) -> Vec<(usize, ParameterValue)> {
    let number = ParameterValue::Number;
    match block {
        30 => vec![(0, number(1.5))],
        100 => vec![(1, number(6.0))],
        110 => vec![(2, number(1.0))],
        150 => vec![(3, ParameterValue::Toggle(false))],
        200 => vec![(4, number(0.4))],
        220 => vec![(6, ParameterValue::Choice { choice: 2 })],
        260 => vec![(0, number(4000.0))],
        _ => vec![],
    }
}

fn parameter_ids(instrument: &str) -> Vec<String> {
    patch_of(instrument, str::to_string).parameters.into_iter().map(|parameter| parameter.id).collect()
}

fn events_of_block(block: usize) -> Vec<MidiEvent> {
    let on = |note, velocity| MidiEvent::NoteOn { note, velocity };
    let off = |note| MidiEvent::NoteOff { note };
    match block {
        1 => vec![on(48, 100)],
        20 => vec![on(55, 60), on(64, 127)],
        90 => vec![on(67, 90), off(48)],
        91 => vec![on(72, 30)],
        180 => vec![off(55), off(64), off(67), off(72)],
        250 => vec![on(36, 110), on(40, 80), on(43, 70), on(47, 50)],
        320 => vec![off(36), off(40), off(43), off(47)],
        _ => vec![],
    }
}

/// A noise generator in front of all other nodes, so that every node moves to another place.
fn with_an_unrelated_node(patch: &str) -> String {
    patch.replacen(r#""nodes": ["#, r#""nodes": [ { "id": "unrelated", "kind": "module", "unit": "kahuna-std/noise" },"#, 1)
}

fn editable_engine(instrument: &str, devices: &Devices) -> (Engine, Editor<Devices>) {
    Engine::editable(&patch_of(instrument, str::to_string), unit_registry(), ENV, devices.clone()).unwrap()
}

/// The analyzed patch of `instrument` after `edit` has changed its `patch.json`.
fn patch_of(instrument: &str, edit: impl Fn(&str) -> String) -> AnalyzedPatch {
    let loaded = load(&instrument_dir(instrument), "patch");
    let patch = fs::read_to_string(instrument_dir(instrument).join("patch.json")).unwrap();
    analyze(&edit(&patch).parse().unwrap(), &loaded.catalog).unwrap()
}

fn load_golden_synth() -> LoadedInstrument {
    load(&instrument_dir("golden-synth"), "golden")
}

/// Runs one block and returns its loudest sample.
fn peak_of_block(engine: &mut Engine, devices: &Devices) -> f32 {
    devices.audio.lock().unwrap().clear();
    engine.process(256);
    devices.audio.lock().unwrap().iter().fold(0.0, |peak, sample| peak.max(sample.abs()))
}

fn build_engine(instrument: &LoadedInstrument, registry: &UnitRegistry, devices: &Devices) -> eyre::Result<Engine> {
    let patch = analyze(&instrument.graph, &instrument.catalog)?;
    Engine::new(&patch, registry, ENV, devices)
}

/// The message of the engine that cannot be built for a changed copy of the patch of `instrument`.
fn engine_error(instrument: &str, name: &str, edit: impl Fn(&str) -> String, registry: UnitRegistry) -> String {
    let mut loaded = load(&instrument_dir(instrument), name);
    let patch = fs::read_to_string(instrument_dir(instrument).join("patch.json")).unwrap();
    loaded.graph = edit(&patch).parse().unwrap();

    let error = build_engine(&loaded, &registry, &Devices::default()).err().expect("the engine was built");
    format!("{error:#}")
}

fn load(instrument_dir: &Path, name: &str) -> LoadedInstrument {
    let output = output_dir(&format!("load-{name}"));
    let loaded = load_instrument(instrument_dir, &output).unwrap();
    let _ = fs::remove_dir_all(output);
    loaded
}

fn instrument_dir(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/instruments").join(name)
}

fn output_dir(name: &str) -> PathBuf {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let number = NEXT.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!("kahuna-engine-{name}-{}-{number}", std::process::id()))
}

/// MIDI input and audio output of a test: events go in through `midi`, samples come out in `audio`.
#[derive(Default, Clone)]
struct Devices {
    midi: Arc<Mutex<Vec<MidiEvent>>>,
    audio: Arc<Mutex<Vec<f32>>>,
    /// The length of the last block the audio output got.
    last_block: Arc<Mutex<usize>>,
}

struct MidiIn(Arc<Mutex<Vec<MidiEvent>>>);

struct AudioOut {
    samples: Arc<Mutex<Vec<f32>>>,
    last_block: Arc<Mutex<usize>>,
}

impl IoNodeFactory for Devices {
    fn create_midi_in(&self) -> Box<dyn MidiInputNode> {
        Box::new(MidiIn(self.midi.clone()))
    }

    fn create_midi_out(&self) -> Box<dyn MidiOutputNode> {
        unimplemented!("no patch has a MIDI output yet")
    }

    fn create_audio_in(&self) -> Box<dyn AudioInputNode> {
        unimplemented!("no patch has an audio input yet")
    }

    fn create_audio_out(&self) -> Box<dyn AudioOutputNode> {
        Box::new(AudioOut { samples: self.audio.clone(), last_block: self.last_block.clone() })
    }
}

impl MidiInputNode for MidiIn {
    fn process(&mut self, out: &mut Vec<MidiEvent>) {
        out.clear();
        out.append(&mut self.0.lock().unwrap());
    }
}

impl AudioOutputNode for AudioOut {
    fn process(&mut self, left: &[f32], _right: &[f32]) {
        *self.last_block.lock().unwrap() = left.len();
        self.samples.lock().unwrap().extend_from_slice(left);
    }
}

/// Counts the calls of the allocator on a thread while [`allocator_calls`] runs on it.
struct CountingAllocator;

thread_local! {
    static CALLS: Cell<Option<usize>> = const { Cell::new(None) };
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count_call();
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        count_call();
        unsafe { System.dealloc(pointer, layout) }
    }
}

fn allocator_calls(run: impl FnOnce()) -> usize {
    CALLS.set(Some(0));
    run();
    CALLS.replace(None).unwrap()
}

fn count_call() {
    CALLS.set(CALLS.get().map(|calls| calls + 1));
}
