//! A patch with several errors reports each of them once, with its place.

use std::path::Path;
use std::sync::OnceLock;

use kahuna_compiler::pipeline::{load_instrument, LoadedInstrument};
use kahuna_patch::analysis::analyze;
use kahuna_patch::catalog::ValueRange;
use kahuna_patch::diagnostics::{Diagnostic, DiagnosticCode, Severity};
use kahuna_patch::parameters::ParameterValues;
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
    "defaults": { "sine_0.frequency": null } }"#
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
fn a_modulation_sweeps_the_port_from_its_start_value() {
  let patch = r#"{ "nodes": [
      { "id": "lfo_0", "kind": "module", "unit": "kahuna-std/sine" },
      { "id": "adsr_0", "kind": "module", "unit": "kahuna-std/adsr" }
    ], "edges": [
      { "from": "lfo_0.out", "to": "adsr_0.sustain", "low": -0.2, "high": 0.2 },
      { "from": "lfo_0.out", "to": "adsr_0.sustain", "low": 0.1, "high": -0.1 }
    ], "defaults": { "lfo_0.frequency": 2, "adsr_0.gate": true, "adsr_0.sustain": 0.7 } }"#;

  let analyzed = analyze(&patch.parse().unwrap(), &instrument().catalog).unwrap();

  assert_eq!(analyzed.ranges.outputs["lfo_0.out"], range(-1.0, 1.0));
  assert_eq!(analyzed.ranges.inputs["lfo_0.frequency"], range(2.0, 2.0));
  assert_eq!(analyzed.ranges.inputs["adsr_0.sustain"], range(0.4, 1.0));
  assert_eq!(analyzed.warnings, []);
}

#[test]
fn a_modulated_input_is_limited_to_the_range_of_its_port() {
  let patch = r#"{ "nodes": [
      { "id": "lfo_0", "kind": "module", "unit": "kahuna-std/sine" },
      { "id": "adsr_0", "kind": "module", "unit": "kahuna-std/adsr" }
    ], "edges": [
      { "from": "lfo_0.out", "to": "adsr_0.sustain", "low": -2, "high": 2 }
    ], "defaults": { "lfo_0.frequency": 2, "adsr_0.gate": true, "adsr_0.sustain": 0.7 } }"#;

  let analyzed = analyze(&patch.parse().unwrap(), &instrument().catalog).unwrap();

  assert_eq!(analyzed.ranges.inputs["adsr_0.sustain"], range(0.0, 1.0));
  assert_eq!(analyzed.warnings, []);
}

#[test]
fn a_modulation_needs_both_offsets_and_a_source_with_a_range() {
  let patch = |edge: &str| {
    format!(
      r#"{{ "nodes": [
          {{ "id": "lfo_0", "kind": "module", "unit": "kahuna-std/sine" }},
          {{ "id": "scale_0", "kind": "operator", "unit": "kahuna-std/scale-offset" }},
          {{ "id": "adsr_0", "kind": "module", "unit": "kahuna-std/adsr" }}
        ], "edges": [
          {{ "from": "lfo_0.out", "to": "scale_0.input" }},
          {edge}
        ], "defaults": {{ "lfo_0.frequency": 2, "adsr_0.gate": true, "adsr_0.sustain": 0.7, "scale_0.scale": 0 }} }}"#
    )
  };

  let missing = errors_of(&patch(r#"{ "from": "lfo_0.out", "to": "adsr_0.sustain", "low": 1 }"#));
  let constant = errors_of(&patch(r#"{ "from": "scale_0.out", "to": "adsr_0.sustain", "low": 0, "high": 1 }"#));

  assert!(missing[0].message.contains("needs a number as 'high'"), "{missing:?}");
  assert_eq!(placed(&constant), [(DiagnosticCode::InvalidModulation, Some("adsr_0"), Some("sustain"))]);
  assert!(constant[0].message.contains("its range is unknown"), "{constant:?}");
}

#[test]
fn a_sum_of_lanes_beyond_the_range_of_an_input_is_a_warning() {
  let patch = r#"{ "nodes": [
      { "id": "poly_0", "kind": "region", "region": "kahuna-std/poly", "lanes": 4, "nodes": [
        { "id": "sine_0", "kind": "module", "unit": "kahuna-std/sine" },
        { "id": "merge_0", "kind": "merge", "mode": "sum" },
        { "id": "merge_1", "kind": "merge", "mode": "average" }
      ] },
      { "id": "midi_in_0", "kind": "interface", "interface": "midi_in" },
      { "id": "audio_out_0", "kind": "interface", "interface": "audio_out" }
    ], "edges": [
      { "from": "midi_in_0.midi_events", "to": "poly_0.midi_events" },
      { "from": "sine_0.out", "to": "merge_0.in" },
      { "from": "sine_0.out", "to": "merge_1.in" },
      { "from": "merge_0.out", "to": "audio_out_0.left" },
      { "from": "merge_1.out", "to": "audio_out_0.right" }
    ], "defaults": { "sine_0.frequency": 440 } }"#;

  let analyzed = analyze(&patch.parse().unwrap(), &instrument().catalog).unwrap();

  assert_eq!(analyzed.ranges.outputs["merge_0.out"], range(-4.0, 4.0));
  assert_eq!(analyzed.ranges.outputs["merge_1.out"], range(-1.0, 1.0));
  assert_eq!(placed(&analyzed.warnings), [(DiagnosticCode::RangeExceeded, Some("audio_out_0"), Some("left"))]);
  assert_eq!(analyzed.warnings[0].message, "'audio_out_0.left' receives values in -4..=4, outside the range -1..=1 of the port");
}

#[test]
fn the_range_of_an_operator_follows_from_its_inputs() {
  let patch = r#"{ "nodes": [
      { "id": "add_0", "kind": "operator", "unit": "kahuna-std/add" },
      { "id": "multiply_0", "kind": "operator", "unit": "kahuna-std/multiply" },
      { "id": "scale_0", "kind": "operator", "unit": "kahuna-std/scale-offset" },
      { "id": "clamp_0", "kind": "operator", "unit": "kahuna-std/clamp" },
      { "id": "audio_out_0", "kind": "interface", "interface": "audio_out" },
      { "id": "audio_in_0", "kind": "interface", "interface": "audio_in" }
    ], "edges": [
      { "from": "audio_in_0.left", "to": "add_0.in[0]" },
      { "from": "audio_in_0.right", "to": "add_0.in[1]" },
      { "from": "audio_in_0.right", "to": "add_0.in[2]" },
      { "from": "add_0.out", "to": "multiply_0.in[0]" },
      { "from": "audio_in_0.left", "to": "multiply_0.in[1]" },
      { "from": "multiply_0.out", "to": "scale_0.input" },
      { "from": "scale_0.out", "to": "clamp_0.input" },
      { "from": "multiply_0.out", "to": "audio_out_0.left" },
      { "from": "clamp_0.out", "to": "audio_out_0.right" }
    ], "defaults": { "scale_0.scale": -2, "scale_0.offset": 0.5 } }"#;

  let analyzed = analyze(&patch.parse().unwrap(), &instrument().catalog).unwrap();

  assert_eq!(analyzed.ranges.outputs["add_0.out"], range(-3.0, 3.0));
  assert_eq!(analyzed.ranges.outputs["multiply_0.out"], range(-3.0, 3.0));
  assert_eq!(analyzed.ranges.outputs["scale_0.out"], range(-5.5, 6.5));
  assert_eq!(analyzed.ranges.outputs["clamp_0.out"], range(-1.0, 1.0));
  assert_eq!(analyzed.ranges.inputs["audio_out_0.left"], range(-3.0, 3.0));
  // What operators calculate is not warned about.
  assert_eq!(analyzed.warnings, []);
}

#[test]
fn an_exposed_port_can_receive_the_whole_range_of_its_parameter() {
  let patch = r#"{ "nodes": [
      { "id": "lfo_0", "kind": "module", "unit": "kahuna-std/sine" },
      { "id": "scale_0", "kind": "operator", "unit": "kahuna-std/scale-offset" },
      { "id": "adsr_0", "kind": "module", "unit": "kahuna-std/adsr" }
    ], "edges": [
      { "from": "lfo_0.out", "to": "scale_0.input" },
      { "from": "scale_0.out", "to": "adsr_0.sustain", "low": -0.2, "high": 0.2 }
    ], "defaults": { "lfo_0.frequency": 2, "adsr_0.gate": true, "adsr_0.sustain": 0.5, "scale_0.scale": 0.5 },
    "parameters": [ { "id": "depth", "name": "Depth", "port": "scale_0.scale", "range": [0, 1] } ] }"#;

  let analyzed = analyze(&patch.parse().unwrap(), &instrument().catalog).unwrap();

  assert_eq!(analyzed.ranges.inputs["scale_0.scale"], range(0.0, 1.0));
  // 'low' and 'high' stand for the ends of this range, so the knob at its default sweeps half of them
  assert_eq!(analyzed.ranges.outputs["scale_0.out"], range(-1.0, 1.0));
}

fn range(low: f64, high: f64) -> ValueRange {
  ValueRange([Some(low), Some(high)])
}

#[test]
fn a_parameter_is_completed_with_what_the_patch_and_the_unit_say() {
  let patch = with_parameters(
    r#"{ "id": "release", "name": "Release", "port": "adsr_0.release", "range": [0, 5], "unit": "s", "skew": 0.5 },
       { "id": "sustain", "name": "Sustain", "port": "adsr_0.sustain" },
       { "id": "pitch", "name": "Pitch", "port": "sine_0.frequency", "range": [20, 2000] },
       { "id": "hold", "name": "Hold", "port": "adsr_0.gate" },
       { "id": "level", "name": "Level", "port": "scale-offset_0.scale", "range": [0, 2] }"#,
  );

  let analyzed = analyze(&patch.parse().unwrap(), &instrument().catalog).unwrap();

  let number = |default, range, skew, unit: Option<&str>| ParameterValues::Number { default, range, skew, unit: unit.map(str::to_string) };
  let parameters = analyzed.parameters.iter().map(|parameter| (parameter.id.as_str(), parameter.values.clone())).collect::<Vec<_>>();
  assert_eq!(
    parameters,
    [
      ("release", number(1.5, [0.0, 5.0], 0.5, Some("s"))),
      ("sustain", number(0.7, [0.0, 1.0], 1.0, None)),
      ("pitch", number(440.0, [20.0, 2000.0], 1.0, None)),
      ("hold", ParameterValues::Toggle { default: true }),
      ("level", number(1.0, [0.0, 2.0], 1.0, None)),
    ]
  );
  assert_eq!(analyzed.warnings, []);
}

#[test]
fn a_parameter_that_cannot_work_is_an_error() {
  use DiagnosticCode::{DuplicateParameterId, InvalidParameter, UnknownNode, UnknownPort};
  let release = |fields: &str| format!(r#"{{ "id": "release", "name": "Release", "port": "adsr_0.release", "range": [0, 5]{fields} }}"#);
  let exposing = |port: &str| format!(r#"{{ "id": "value", "name": "Value", "port": "{port}", "range": [0, 1000] }}"#);
  let cases = [
    (r#"{ "id": "release", "name": "Release", "port": "adsr_0.release" }"#.to_string(), InvalidParameter, "needs a 'range'"),
    (release("").replace("[0, 5]", "[5, 0]"), InvalidParameter, "from a smaller to a larger number"),
    (release("").replace("[0, 5]", "[2, 5]"), InvalidParameter, "starts at 1.5, outside its range [2, 5]"),
    (release(r#", "skew": -1"#), InvalidParameter, "'skew' above 0"),
    (release("").replace(r#""id": "release""#, r#""id": "Amp Release""#), InvalidParameter, "is not valid"),
    (release("").replace(r#""name": "Release""#, r#""name": " ""#), InvalidParameter, "needs a name"),
    (format!("{}, {}", release(""), release("").replace("adsr_0.release", "adsr_0.attack")), DuplicateParameterId, "duplicate parameter id"),
    (
      format!("{}, {}", release("").replace(r#""release","#, r#""an","#), release("").replace(r#""release","#, r#""c0","#).replace("adsr_0.release", "adsr_0.attack")),
      DuplicateParameterId,
      "have the same hash",
    ),
    (format!("{}, {}", release(""), release("").replace(r#""release","#, r#""tail","#)), InvalidParameter, "both expose"),
    (r#"{ "id": "hold", "name": "Hold", "port": "adsr_0.gate", "range": [0, 1] }"#.to_string(), InvalidParameter, "is a switch"),
    (exposing("ghost_0.frequency"), UnknownNode, "does not exist"),
    (exposing("sine_0.pitch"), UnknownPort, "has no input port"),
    (exposing("audio_out_0.left"), InvalidParameter, "cannot expose"),
    (exposing("sine_0.frequency[0]"), InvalidParameter, "is not indexed"),
  ];

  for (parameters, code, message) in cases {
    let errors = errors_of(&with_parameters(&parameters));

    assert_eq!(errors.len(), 1, "{parameters}: {errors:?}");
    assert!(errors[0].code == code && errors[0].message.contains(message), "{parameters}: {errors:?}");
  }
}

#[test]
fn an_input_of_an_enum_type_takes_the_name_of_a_variant() {
  let patch = |color: &str, parameters: &str| {
    format!(
      r#"{{ "nodes": [ {{ "id": "noise_0", "kind": "module", "unit": "kahuna-std/noise" }} ],
        "defaults": {{ "noise_0.color": {color} }}, "parameters": [ {parameters} ] }}"#
    )
  };
  let exposed = r#"{ "id": "color", "name": "Color", "port": "noise_0.color" }"#;

  let analyzed = analyze(&patch(r#""Pink""#, exposed).parse().unwrap(), &instrument().catalog).unwrap();

  let ParameterValues::Choice { default, options, .. } = &analyzed.parameters[0].values else {
    panic!("the parameter is not a choice: {:?}", analyzed.parameters[0].values)
  };
  assert_eq!((*default, options.as_slice()), (1, ["White", "Pink", "Brown"].map(String::from).as_slice()));
  for wrong in [r#""pink""#, "1", "true"] {
    let errors = errors_of(&patch(wrong, ""));
    assert!(errors[0].message.contains(r#"must be one of "White", "Pink", "Brown""#), "{wrong}: {errors:?}");
  }
  let ranged = exposed.replace(" }", r#", "range": [0, 2] }"#);
  assert!(errors_of(&patch(r#""Pink""#, &ranged))[0].message.contains("is a choice"));
}

#[test]
fn a_parameter_needs_a_value_to_start_from() {
  let patch = with_parameters(r#"{ "id": "pitch", "name": "Pitch", "port": "sine_0.frequency", "range": [20, 2000] }"#)
    .replace(r#""sine_0.frequency": 440, "#, "");

  let errors = errors_of(&patch);

  assert_eq!(errors.iter().map(|error| error.code).collect::<Vec<_>>(), [DiagnosticCode::MissingConnection, DiagnosticCode::InvalidParameter]);
}

#[test]
fn a_parameter_without_effect_or_beyond_the_port_is_a_warning() {
  let patch = with_parameters(
    r#"{ "id": "level", "name": "Level", "port": "scale-offset_0.input", "range": [0, 1] },
       { "id": "sustain", "name": "Sustain", "port": "adsr_0.sustain", "range": [0, 2] }"#,
  )
  .replace(r#""adsr_0.release": 1.5 }"#, r#""adsr_0.release": 1.5, "scale-offset_0.input": 0.5 }"#);

  let analyzed = analyze(&patch.parse().unwrap(), &instrument().catalog).unwrap();

  assert_eq!(analyzed.parameters.len(), 2);
  assert_eq!(
    analyzed.warnings.iter().map(|warning| warning.code).collect::<Vec<_>>(),
    [DiagnosticCode::ParameterWithoutEffect, DiagnosticCode::ParameterOutOfRange]
  );
}

#[test]
fn a_parameter_of_a_failed_node_is_not_reported() {
  let errors = errors_of(
    r#"{ "nodes": [ { "id": "reverb_0", "kind": "module", "unit": "kahuna-std/reverb" } ],
         "parameters": [ { "id": "size", "name": "Size", "port": "reverb_0.size" } ] }"#,
  );

  assert_eq!(placed(&errors), [(DiagnosticCode::UnknownUnit, Some("reverb_0"), None)]);
}

#[test]
fn every_parameter_that_cannot_be_read_is_named() {
  let error = r#"{ "nodes": [], "parameters": [ { "id": "release" }, { "name": "Tail" } ] }"#.parse::<PatchGraph>().unwrap_err();

  let messages = error.0.iter().map(|diagnostic| (diagnostic.code, diagnostic.message.as_str())).collect::<Vec<_>>();
  assert!(messages.iter().all(|(code, _)| *code == DiagnosticCode::InvalidParameter), "{messages:?}");
  assert!(messages[0].1.contains("parameter 'release'") && messages[1].1.contains("position 1"), "{messages:?}");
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

/// A patch that is valid without its parameters.
fn with_parameters(parameters: &str) -> String {
  format!(
    r#"{{ "nodes": [
      {{ "id": "sine_0", "kind": "module", "unit": "kahuna-std/sine" }},
      {{ "id": "adsr_0", "kind": "module", "unit": "kahuna-std/adsr" }},
      {{ "id": "scale-offset_0", "kind": "operator", "unit": "kahuna-std/scale-offset" }},
      {{ "id": "audio_out_0", "kind": "interface", "interface": "audio_out" }}
    ], "edges": [
      {{ "from": "sine_0.out", "to": "scale-offset_0.input" }},
      {{ "from": "scale-offset_0.out", "to": "audio_out_0.left" }},
      {{ "from": "scale-offset_0.out", "to": "audio_out_0.right" }}
    ], "defaults": {{ "sine_0.frequency": 440, "adsr_0.gate": true, "adsr_0.release": 1.5 }},
      "parameters": [ {parameters} ] }}"#
  )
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
