//! A patch with several errors reports each of them once, with its place.

use std::path::Path;
use std::sync::OnceLock;

use kahuna_compiler::pipeline::{load_instrument, LoadedInstrument};
use kahuna_patch::analysis::analyze;
use kahuna_patch::diagnostics::{Diagnostic, DiagnosticCode, Severity};
use kahuna_patch::patch_graph::PatchGraph;

#[test]
fn independent_errors_are_all_reported() {
  let errors = errors_of(
    r#"{ "nodes": [
      { "id": "reverb_0", "kind": "module", "unit": "kahuna-std/reverb" },
      { "id": "sine_0", "kind": "module", "unit": "kahuna-std/sine" },
      { "id": "midi_in_0", "kind": "interface", "interface": "midi_in" },
      { "id": "audio_out_0", "kind": "interface", "interface": "audio_out" }
    ], "edges": [
      { "from": "midi_in_0.midi_events", "to": "audio_out_0.left" },
      { "from": "ghost_0.out", "to": "audio_out_0.right" }
    ] }"#,
  );

  assert_eq!(
    placed(&errors),
    [
      (DiagnosticCode::UnknownNode, Some("ghost_0"), None),
      (DiagnosticCode::UnknownUnit, Some("reverb_0"), None),
      (DiagnosticCode::MissingConnection, Some("sine_0"), Some("frequency")),
      (DiagnosticCode::TypeMismatch, Some("audio_out_0"), Some("left")),
    ]
  );
  assert_eq!(errors[3].edge.as_ref().unwrap().from, "midi_in_0.midi_events");
}

#[test]
fn the_consumers_of_a_failed_node_are_not_reported() {
  let errors = errors_of(
    r#"{ "nodes": [
      { "id": "osc_0", "kind": "module", "unit": "kahuna-std/unknown" },
      { "id": "multiply_0", "kind": "operator", "unit": "kahuna-std/multiply" },
      { "id": "sine_0", "kind": "module", "unit": "kahuna-std/sine" },
      { "id": "audio_out_0", "kind": "interface", "interface": "audio_out" }
    ], "edges": [
      { "from": "osc_0.out", "to": "multiply_0.in[0]" },
      { "from": "osc_0.out", "to": "multiply_0.in[1]" },
      { "from": "multiply_0.out", "to": "sine_0.frequency" },
      { "from": "osc_0.out", "to": "audio_out_0.left" },
      { "from": "osc_0.out", "to": "audio_out_0.right" }
    ] }"#,
  );

  assert_eq!(placed(&errors), [(DiagnosticCode::UnknownUnit, Some("osc_0"), None)]);
}

#[test]
fn each_cycle_is_reported_once() {
  let errors = errors_of(
    r#"{ "nodes": [
      { "id": "a", "kind": "operator", "unit": "kahuna-std/multiply" },
      { "id": "b", "kind": "operator", "unit": "kahuna-std/multiply" },
      { "id": "c", "kind": "operator", "unit": "kahuna-std/multiply" }
    ], "edges": [
      { "from": "a.out", "to": "a.in[0]" }, { "from": "a.out", "to": "a.in[1]" },
      { "from": "b.out", "to": "c.in[0]" }, { "from": "b.out", "to": "c.in[1]" },
      { "from": "c.out", "to": "b.in[0]" }, { "from": "c.out", "to": "b.in[1]" }
    ] }"#,
  );

  assert_eq!(errors.iter().map(|error| error.code).collect::<Vec<_>>(), [DiagnosticCode::Cycle; 2]);
}

#[test]
fn averaged_events_are_an_error_of_the_analysis() {
  let errors = errors_of(
    r#"{ "nodes": [
      { "id": "midi_in_0", "kind": "interface", "interface": "midi_in" },
      { "id": "poly_0", "kind": "region", "region": "kahuna-std/poly", "lanes": 4, "nodes": [
        { "id": "merge_0", "kind": "merge", "mode": "average" }
      ] }
    ], "edges": [
      { "from": "midi_in_0.midi_events", "to": "poly_0.midi_events" },
      { "from": "poly_0.out", "to": "merge_0.in" }
    ] }"#,
  );

  assert_eq!(placed(&errors), [(DiagnosticCode::AveragedEvents, Some("merge_0"), None)]);
}

#[test]
fn every_unreadable_entry_is_reported_also_inside_regions() {
  let error = r#"{ "nodes": [
      { "id": "cv_0", "kind": "interface", "interface": "cv_in" },
      { "id": "poly_0", "kind": "region", "region": "kahuna-std/poly", "lanes": 4, "nodes": [
        { "id": "merge_0", "kind": "merge", "mode": "max" }
      ] }
    ],
    "edges": [ { "from": "nowhere", "to": "merge_0.in" } ],
    "defaults": { "sine_0.frequency": "high" } }"#
    .parse::<PatchGraph>()
    .unwrap_err();

  assert_eq!(
    placed(&error.0),
    [
      (DiagnosticCode::InvalidNode, Some("cv_0"), None),
      (DiagnosticCode::InvalidNode, Some("merge_0"), None),
      (DiagnosticCode::InvalidEdge, None, None),
      (DiagnosticCode::InvalidDefault, Some("sine_0"), Some("frequency")),
    ]
  );
}

#[test]
fn a_default_outside_the_range_of_its_port_is_a_warning_and_the_patch_stays_valid() {
  let patch = r#"{ "nodes": [ { "id": "adsr_0", "kind": "module", "unit": "kahuna-std/adsr" } ],
    "defaults": { "adsr_0.gate": true, "adsr_0.sustain": 1.5, "adsr_0.release": 0, "adsr_0.attack": -1 } }"#;

  let warnings = analyze(&patch.parse().unwrap(), &instrument().catalog).unwrap().warnings;

  assert_eq!(
    placed(&warnings),
    [
      (DiagnosticCode::DefaultOutOfRange, Some("adsr_0"), Some("attack")),
      (DiagnosticCode::DefaultOutOfRange, Some("adsr_0"), Some("sustain")),
    ]
  );
  assert!(warnings.iter().all(|warning| warning.severity == Severity::Warning));
  assert_eq!(warnings[1].message, "default 'adsr_0.sustain' is 1.5, outside the range 0..=1 of the port");
}

#[test]
fn warnings_are_reported_along_with_errors() {
  let patch = r#"{ "nodes": [ { "id": "adsr_0", "kind": "module", "unit": "kahuna-std/adsr" },
      { "id": "sine_0", "kind": "module", "unit": "kahuna-std/sine" } ],
    "defaults": { "adsr_0.sustain": 1.5 } }"#;

  let severities = errors_of(patch).iter().map(|diagnostic| diagnostic.severity).collect::<Vec<_>>();

  assert!(severities.contains(&Severity::Warning) && severities.contains(&Severity::Error), "{severities:?}");
}

#[test]
fn the_examples_have_no_warnings() {
  for example in ["aurora-veil", "event-horizon", "nebula-stack"] {
    let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("../examples").join(example);
    let output = std::env::temp_dir().join(format!("kahuna-diagnostics-{example}-{}", std::process::id()));
    let loaded = load_instrument(&directory, &output).unwrap();

    let analyzed = analyze(&loaded.graph, &loaded.catalog).unwrap();

    assert_eq!(analyzed.warnings, [], "{example}");
    let _ = std::fs::remove_dir_all(output);
  }
}

#[test]
fn text_that_is_no_json_has_its_own_code() {
  let error = "not json".parse::<PatchGraph>().unwrap_err();

  assert_eq!(error.0[0].code, DiagnosticCode::InvalidJson);
}

fn errors_of(patch: &str) -> Vec<Diagnostic> {
  analyze(&patch.parse().unwrap(), &instrument().catalog).unwrap_err().0
}

fn placed(errors: &[Diagnostic]) -> Vec<(DiagnosticCode, Option<&str>, Option<&str>)> {
  errors.iter().map(|error| (error.code, error.node.as_deref(), error.port.as_deref())).collect()
}

fn instrument() -> &'static LoadedInstrument {
  static INSTRUMENT: OnceLock<LoadedInstrument> = OnceLock::new();
  INSTRUMENT.get_or_init(|| {
    let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/instruments/golden-synth");
    let output = std::env::temp_dir().join(format!("kahuna-diagnostics-{}", std::process::id()));
    load_instrument(&directory, &output).unwrap()
  })
}
