//! Which values can arrive at the ports of a patch, derived from the ranges of the units, the cables, the
//! modulations and the values of unconnected ports. Nothing here changes what runs: a range is what a patch
//! is expected to do, and no value is clamped to it.

use std::collections::{BTreeMap, HashMap, HashSet};

use serde::Serialize;

use crate::analysis::{Operand, interface_ports, AnalyzedNode, Behavior, BufferRef, Constant, MergeMode, ResolvedInput};
use crate::catalog::{Arity, CallStyle, ValueRange};
use crate::diagnostics::{Diagnostic, DiagnosticCode};
use crate::operator_ranges::operator_range;
use crate::parameters::{AnalyzedParameter, ParameterValues};
use crate::patch_graph::InterfaceKind;

/// The values that can arrive at the ports of a patch, by port: `filter_0.cutoff`, and `mult_0.in[1]` for one
/// connection of an input that takes several. A port whose values are unknown is missing.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct PortRanges {
  pub inputs: BTreeMap<String, ValueRange>,
  pub outputs: BTreeMap<String, ValueRange>,
}

/// The ranges of all ports of `nodes`, which are in the order they run. An input that starts from one of
/// `parameters` takes any value of its range.
pub fn derive_ranges(nodes: &[AnalyzedNode], parameters: &[AnalyzedParameter]) -> PortRanges {
  let region_lanes = region_lanes(nodes);
  let mut ranges = PortRanges::default();
  for node in nodes {
    for input in &node.inputs {
      ranges.inputs.extend(input_ranges(&node.id, input, parameters, &ranges.outputs));
    }
    let outputs = output_ranges(node, &region_lanes, &ranges);
    ranges.outputs.extend(outputs);
  }
  ranges
}

/// A warning for every input that is fed beyond its range. A modulated input is limited to its range and a
/// value in the `defaults` of the patch has its own warning, so both are left out. So is what value operators calculate: the bounds of their
/// results are the extremes of all combinations of their inputs, which e.g. a pitch ratio never gets near.
pub fn range_warnings(nodes: &[AnalyzedNode], ranges: &PortRanges) -> Vec<Diagnostic> {
  let calculated = calculated_outputs(nodes);
  nodes
    .iter()
    .flat_map(|node| node.inputs.iter().map(move |input| (node, input)))
    .filter(|(_, input)| input.modulations.is_empty())
    .filter(|(_, input)| !sources(input).any(|source| calculated.contains(&key_of(source))))
    .flat_map(|(node, input)| input_warnings(&node.id, input, ranges))
    .collect()
}

fn input_warnings(node_id: &str, input: &ResolvedInput, ranges: &PortRanges) -> Vec<Diagnostic> {
  let Some(expected) = input.port.range else { return Vec::new() };
  if input.connections.is_empty() {
    return Vec::new();
  }
  input_keys(node_id, input)
    .into_iter()
    .filter_map(|key| {
      let arriving = *ranges.inputs.get(&key)?;
      if encloses(expected, arriving) {
        return None;
      }
      let message = format!("'{key}' receives values in {arriving}, outside the range {expected} of the port");
      Some(Diagnostic::warning(DiagnosticCode::RangeExceeded, message).at_port(node_id, &input.port.name))
    })
    .collect()
}

/// The outputs of value operators, and of the merges of these.
fn calculated_outputs(nodes: &[AnalyzedNode]) -> HashSet<String> {
  let mut calculated = HashSet::new();
  for node in nodes {
    let is_calculated = match &node.behavior {
      Behavior::Unit { spec } => matches!(spec.call_style, CallStyle::ValueOperator { .. }),
      Behavior::Merge { .. } => {
        node.inputs.iter().flat_map(sources).any(|source| calculated.contains(&key_of(source)))
      }
      _ => false,
    };
    if is_calculated {
      calculated.extend(node.outputs.iter().map(key_of));
    }
  }
  calculated
}

/// What feeds an input.
fn sources(input: &ResolvedInput) -> impl Iterator<Item = &BufferRef> {
  input.connections.iter().map(|connection| &connection.source)
}

/// The keys of an input in `PortRanges::inputs`: one per indexed connection, else one for the port.
fn input_keys(node_id: &str, input: &ResolvedInput) -> Vec<String> {
  let port = format!("{node_id}.{}", input.port.name);
  let indexed = input
    .connections
    .iter()
    .filter_map(|connection| connection.index.map(|index| format!("{port}[{index}]")))
    .collect::<Vec<_>>();
  if indexed.is_empty() { vec![port] } else { indexed }
}

fn input_ranges(
  node_id: &str,
  input: &ResolvedInput,
  parameters: &[AnalyzedParameter],
  outputs: &BTreeMap<String, ValueRange>,
) -> Vec<(String, ValueRange)> {
  let port = format!("{node_id}.{}", input.port.name);
  if input.port.arity == Arity::Variadic {
    return input
      .operands()
      .into_iter()
      .filter_map(|operand| {
        let (index, range) = match operand {
          Operand::Cable(connection) => (connection.index?, source_range(&connection.source, outputs)),
          Operand::Value(value) => {
            let range = match value.parameter {
              Some(index) => parameter_range(&parameters[index]),
              None => constant_range(value.value),
            };
            (value.index, range)
          }
        };
        Some((format!("{port}[{index}]"), range?))
      })
      .collect();
  }

  let start = match input.connections.first() {
    Some(connection) => source_range(&connection.source, outputs),
    None => match input.parameter {
      Some(index) => parameter_range(&parameters[index]),
      None => default_range(input),
    },
  };
  let range = if input.modulations.is_empty() { start } else { Some(modulated_range(start, input)) };
  range.filter(|range| range.0 != [None, None]).map(|range| (port, rounded(range))).into_iter().collect()
}

/// The start value plus what every modulation adds between its `low` and `high`, limited to the range of the
/// port, as the patch does when it runs. So the range of the port bounds an unknown start value, too.
fn modulated_range(start: Option<ValueRange>, input: &ResolvedInput) -> ValueRange {
  let start = start.unwrap_or(ValueRange([None, None]));
  let swept = input.modulations.iter().fold(start, |sum, modulation| {
    let [low, high] = [modulation.low, modulation.high].map(shortest);
    add(sum, ValueRange([Some(low.min(high)), Some(low.max(high))]))
  });
  input.port.range.map_or(swept, |limits| clamp(swept, limits))
}

fn clamp(ValueRange([low, high]): ValueRange, ValueRange([minimum, maximum]): ValueRange) -> ValueRange {
  let limit = |value: f64| {
    let raised = minimum.map_or(value, |minimum| value.max(minimum));
    maximum.map_or(raised, |maximum| raised.min(maximum))
  };
  ValueRange([low.map(limit).or(minimum), high.map(limit).or(maximum)])
}

/// A merge gives what its lanes give; every other node what its ports declare.
fn output_ranges(
  node: &AnalyzedNode,
  region_lanes: &HashMap<&str, usize>,
  ranges: &PortRanges,
) -> Vec<(String, ValueRange)> {
  let PortRanges { inputs, outputs } = ranges;
  node
    .outputs
    .iter()
    .filter_map(|buffer| {
      let range = match &node.behavior {
        Behavior::Merge { mode } => merged_range(*mode, node, region_lanes, outputs),
        Behavior::AudioIn => {
          let (_, ports) = interface_ports(InterfaceKind::AudioIn);
          ports.into_iter().find(|port| port.name == buffer.port_name)?.range
        }
        Behavior::MidiIn | Behavior::MidiOut | Behavior::AudioOut => None,
        Behavior::Unit { spec } if matches!(spec.call_style, CallStyle::ValueOperator { .. }) => {
          operator_range(node, inputs, outputs).map(rounded)
        }
        Behavior::Region { spec, .. } | Behavior::Unit { spec } => {
          spec.outputs.iter().find(|port| port.name == buffer.port_name)?.range
        }
      }?;
      Some((key_of(buffer), range))
    })
    .collect()
}

fn merged_range(
  mode: MergeMode,
  merge: &AnalyzedNode,
  region_lanes: &HashMap<&str, usize>,
  outputs: &BTreeMap<String, ValueRange>,
) -> Option<ValueRange> {
  let source = &merge.inputs.first()?.connections.first()?.source;
  let range = source_range(source, outputs)?;
  match mode {
    MergeMode::Average => Some(range),
    MergeMode::Sum => {
      let lanes = *region_lanes.get(source.domain.innermost_region()?)?;
      Some(rounded(scale(range, lanes as f64)))
    }
  }
}

/// The values a host can give a number; a switch has none.
fn parameter_range(parameter: &AnalyzedParameter) -> Option<ValueRange> {
  match parameter.values {
    ParameterValues::Number { range, .. } => Some(ValueRange(range.map(|side| Some(shortest(side))))),
    ParameterValues::Toggle { .. } | ParameterValues::Choice { .. } => None,
  }
}

/// The single value of an input without a cable: from the patch, else from the unit.
fn default_range(input: &ResolvedInput) -> Option<ValueRange> {
  constant_range(input.default.or(input.port.unit_default)?)
}

fn constant_range(constant: Constant) -> Option<ValueRange> {
  let Constant::Number(value) = constant else { return None };
  let value = shortest(value);
  Some(ValueRange([Some(value), Some(value)]))
}

fn source_range(source: &BufferRef, outputs: &BTreeMap<String, ValueRange>) -> Option<ValueRange> {
  outputs.get(&key_of(source)).copied()
}

fn key_of(buffer: &BufferRef) -> String {
  format!("{}.{}", buffer.node_id, buffer.port_name)
}

fn region_lanes(nodes: &[AnalyzedNode]) -> HashMap<&str, usize> {
  nodes
    .iter()
    .filter_map(|node| match &node.behavior {
      Behavior::Region { lanes, .. } => Some((node.id.as_str(), *lanes)),
      _ => None,
    })
    .collect()
}

/// An open side stays open; a negative factor swaps the sides.
fn scale(ValueRange([low, high]): ValueRange, factor: f64) -> ValueRange {
  let [low, high] = [low, high].map(|side| side.map(|side| side * factor));
  ValueRange(if factor < 0.0 { [high, low] } else { [low, high] })
}

fn add(ValueRange([low, high]): ValueRange, ValueRange([other_low, other_high]): ValueRange) -> ValueRange {
  ValueRange([low.zip(other_low).map(|(a, b)| a + b), high.zip(other_high).map(|(a, b)| a + b)])
}

fn encloses(ValueRange([low, high]): ValueRange, ValueRange([other_low, other_high]): ValueRange) -> bool {
  low.is_none_or(|low| other_low.is_some_and(|other| other >= low))
    && high.is_none_or(|high| other_high.is_some_and(|other| other <= high))
}

/// Cables carry `f32`: rounding to it keeps `0.1 + 0.2` from ending up beside `0.3`.
fn rounded(ValueRange(sides): ValueRange) -> ValueRange {
  ValueRange(sides.map(|side| side.map(|side| shortest(side as f32))))
}

/// The `f64` that is written like the `f32`: `0.1`, not `0.10000000149011612`.
fn shortest(value: f32) -> f64 {
  value.to_string().parse().unwrap_or_else(|_| f64::from(value))
}
