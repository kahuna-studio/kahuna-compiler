//! The parameters of a patch as `nice-plug` shows them to the host. The host sets, saves and restores
//! these; the patch reads its own copy, which is brought up to date before every chunk.

use kahuna_core::parameters::{ParameterDescriptor, ParameterKind, ParameterValue, PatchParameters};
use nice_plug::params::internals::ParamPtr;
use nice_plug::prelude::{BoolParam, FloatParam, FloatRange, Param, Params};
use std::sync::{Arc, Mutex};

/// One `nice-plug` parameter per parameter of the patch, in the order of the patch.
pub(crate) struct PluginParameters {
  entries: Vec<Entry>,
}

struct Entry {
  id: &'static str,
  param: HostParameter,
}

enum HostParameter {
  Number(FloatParam),
  Toggle(BoolParam),
}

impl PluginParameters {
  pub fn new(descriptors: &[ParameterDescriptor]) -> Self {
    let entries = descriptors.iter().map(Entry::new).collect();
    Self { entries }
  }

  /// Hands the current values of the host to the patch. Neither locks nor allocates.
  pub fn write_to(&self, patch_parameters: &PatchParameters) {
    for (index, entry) in self.entries.iter().enumerate() {
      patch_parameters.set(index, entry.param.value());
    }
  }
}

// SAFETY: the pointers lead into `entries`, which is never changed after `new`, so they stay valid as
// long as this object does.
unsafe impl Params for PluginParameters {
  fn param_map(&self) -> Vec<(String, ParamPtr, String)> {
    self.entries.iter().map(|entry| (entry.id.to_string(), entry.param.pointer(), String::new())).collect()
  }
}

impl Entry {
  fn new(descriptor: &ParameterDescriptor) -> Self {
    let ParameterDescriptor { id, name, kind } = *descriptor;
    let param = match kind {
      ParameterKind::Number { default, range, skew, unit } => {
        HostParameter::Number(number_parameter(name, default, range, skew, unit))
      }
      ParameterKind::Toggle { default } => HostParameter::Toggle(BoolParam::new(name, default)),
    };
    Self { id, param }
  }
}

impl HostParameter {
  fn value(&self) -> ParameterValue {
    match self {
      HostParameter::Number(param) => ParameterValue::Number(param.modulated_plain_value()),
      HostParameter::Toggle(param) => ParameterValue::Toggle(param.modulated_plain_value()),
    }
  }

  fn pointer(&self) -> ParamPtr {
    match self {
      HostParameter::Number(param) => param.as_ptr(),
      HostParameter::Toggle(param) => param.as_ptr(),
    }
  }
}

fn number_parameter(
  name: &'static str,
  default: f32,
  [low, high]: [f32; 2],
  skew: f32,
  unit: Option<&'static str>,
) -> FloatParam {
  let range = if skew == 1.0 {
    FloatRange::Linear { min: low, max: high }
  } else {
    FloatRange::Skewed { min: low, max: high, factor: skew }
  };
  let decimals = decimals_for(high - low);
  let unit = unit.map_or("", spaced_unit);
  FloatParam::new(name, default, range)
    .with_unit(unit)
    .with_value_to_string(Arc::new(move |value| number_to_text(value, decimals)))
    .with_string_to_value(Arc::new(move |text| text_to_number(text, unit)))
}

/// The wider the range, the fewer decimals a host shows.
fn decimals_for(span: f32) -> usize {
  match span {
    span if span >= 1000.0 => 0,
    span if span >= 100.0 => 1,
    span if span >= 10.0 => 2,
    _ => 3,
  }
}

fn number_to_text(value: f32, decimals: usize) -> String {
  let text = format!("{value:.decimals$}");
  // "-0.000" would be read back as a value that is written as "0.000".
  match text.strip_prefix('-') {
    Some(digits) if digits.chars().all(|digit| digit == '0' || digit == '.') => digits.to_string(),
    _ => text,
  }
}

/// Reads what a host or a person writes, with or without the unit.
fn text_to_number(text: &str, unit: &str) -> Option<f32> {
  let text = text.trim();
  let number = text.strip_suffix(unit.trim_start()).unwrap_or(text);
  number.trim_end().parse().ok().filter(|value: &f32| value.is_finite())
}

/// `nice-plug` appends the unit to the number as it is and keeps it for the life of the process, so
/// every unit is stored once with the space in front.
fn spaced_unit(unit: &'static str) -> &'static str {
  static UNITS: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());
  let mut units = UNITS.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
  if let Some(known) = units.iter().copied().find(|known| known.trim_start() == unit) {
    return known;
  }
  let spaced: &'static str = Box::leak(format!(" {unit}").into_boxed_str());
  units.push(spaced);
  spaced
}

#[cfg(test)]
mod tests {
  use super::*;

  const DESCRIPTORS: &[ParameterDescriptor] = &[
    ParameterDescriptor {
      id: "cutoff",
      name: "Cutoff",
      kind: ParameterKind::Number { default: 500.0, range: [50.0, 8000.0], skew: 0.5, unit: Some("Hz") },
    },
    ParameterDescriptor { id: "drone", name: "Drone", kind: ParameterKind::Toggle { default: true } },
  ];

  fn number(parameters: &PluginParameters, index: usize) -> &FloatParam {
    match &parameters.entries[index].param {
      HostParameter::Number(param) => param,
      HostParameter::Toggle(_) => panic!("parameter {index} is a switch"),
    }
  }

  #[test]
  fn the_host_lists_the_parameters_of_the_patch_in_their_order() {
    let parameters = PluginParameters::new(DESCRIPTORS);

    let ids: Vec<String> = parameters.param_map().into_iter().map(|(id, _, _)| id).collect();

    assert_eq!(ids, ["cutoff", "drone"]);
  }

  #[test]
  fn the_patch_gets_the_values_of_the_host_parameters() {
    let parameters = PluginParameters::new(DESCRIPTORS);
    let patch_parameters = PatchParameters::of(DESCRIPTORS);
    patch_parameters.set(0, ParameterValue::Number(100.0));
    patch_parameters.set(1, ParameterValue::Toggle(false));

    parameters.write_to(&patch_parameters);

    assert_eq!(patch_parameters.value(0), ParameterValue::Number(500.0));
    assert_eq!(patch_parameters.value(1), ParameterValue::Toggle(true));
  }

  #[test]
  fn a_knob_follows_the_skew_of_the_parameter() {
    let parameters = PluginParameters::new(DESCRIPTORS);

    // low + (high - low) * position^(1 / skew)
    let value = number(&parameters, 0).preview_plain(0.5);

    assert_eq!(value, 50.0 + 7950.0 * 0.25);
  }

  #[test]
  fn a_number_is_written_with_its_unit_and_read_back() {
    let parameters = PluginParameters::new(DESCRIPTORS);
    let cutoff = number(&parameters, 0);

    let text = cutoff.normalized_value_to_string(cutoff.preview_normalized(440.0), true);

    assert_eq!(text, "440 Hz");
    for written in ["440 Hz", "440Hz", " 440 "] {
      assert_eq!(cutoff.string_to_normalized_value(written), Some(cutoff.preview_normalized(440.0)), "{written}");
    }
    assert_eq!(cutoff.string_to_normalized_value("loud"), None);
  }

  #[test]
  fn a_narrow_range_is_shown_with_more_decimals() {
    assert_eq!(number_to_text(0.30000001, decimals_for(1.0)), "0.300");
    assert_eq!(number_to_text(-0.0001, decimals_for(2.0)), "0.000");
    assert_eq!(number_to_text(-0.5, decimals_for(2.0)), "-0.500");
    assert_eq!(number_to_text(440.4, decimals_for(8000.0)), "440");
  }
}
