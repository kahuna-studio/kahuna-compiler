//! The `parameters` of a patch: the values of ports that a host can automate, checked against the analysed
//! nodes and completed with what the units say about their ports.

use std::collections::{HashMap, HashSet};

use crate::analysis::{accepts_defaults, AnalyzedNode, ResolvedInput};
use crate::catalog::{Arity, Constant, ValueKind, ValueRange, ValueType};
use crate::diagnostics::{Diagnostic, DiagnosticCode};
use crate::patch_graph::{Parameter, PatchGraph, PortRef};

/// A parameter of a patch with everything a host has to know about it.
#[derive(Debug, Clone, PartialEq)]
pub struct AnalyzedParameter {
  /// What saved host projects refer to the parameter by.
  pub id: String,
  pub name: String,
  pub node: String,
  pub port: String,
  /// The connection of an input that takes several.
  pub index: Option<usize>,
  pub values: ParameterValues,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ParameterValues {
  /// `range` is `[low, high]`, and `default` lies within it. A knob at `position`, from 0 to 1, stands for
  /// `low + (high - low) * position^(1 / skew)`.
  Number { default: f32, range: [f32; 2], skew: f32, unit: Option<String> },
  Toggle { default: bool },
  /// `default` is an index into `options`. `type_path` is how generated code names the enum.
  Choice { default: u32, options: Vec<String>, type_path: String },
}

/// The parameters in the order of the patch, and what is wrong with them. `nodes` are those that could be
/// analysed: a parameter of another node of the patch is left out without a diagnostic of its own.
pub fn analyze_parameters(graph: &PatchGraph, nodes: &[AnalyzedNode]) -> (Vec<AnalyzedParameter>, Vec<Diagnostic>) {
  let mut diagnostics = id_errors(&graph.parameters);
  diagnostics.extend(shared_port_errors(&graph.parameters));
  let parameters = graph
    .parameters
    .iter()
    .filter_map(|parameter| match analyze_parameter(parameter, graph, nodes, &mut diagnostics) {
      Ok(analyzed) => analyzed,
      Err(error) => {
        diagnostics.push(error);
        None
      }
    })
    .collect();
  (parameters, diagnostics)
}

/// `Ok(None)` if the parameter cannot be checked because of an error that is reported elsewhere.
fn analyze_parameter(
  parameter: &Parameter,
  graph: &PatchGraph,
  nodes: &[AnalyzedNode],
  warnings: &mut Vec<Diagnostic>,
) -> Result<Option<AnalyzedParameter>, Diagnostic> {
  let target = target_of(parameter)?;
  let Some(node) = nodes.iter().find(|node| node.id == target.node) else {
    return match graph.placed_nodes().iter().any(|placed| placed.node.id() == target.node) {
      true => Ok(None),
      false => {
        let message = format!("parameter '{}' is for the node '{}', which does not exist", parameter.id, target.node);
        Err(Diagnostic::new(DiagnosticCode::UnknownNode, message).at_port(&target.node, &target.port))
      }
    };
  };
  let input = exposable_input(parameter, node, &target.port)?;
  if parameter.name.trim().is_empty() {
    return Err(invalid(parameter, &target, "needs a name".to_string()));
  }

  let is_variadic = input.port.arity == Arity::Variadic;
  match target.index {
    None if is_variadic => {
      let problem = format!("is for an input that takes several connections: name one, like '{}[0]'", parameter.port);
      return Err(invalid(parameter, &target, problem));
    }
    Some(_) if !is_variadic => return Err(invalid(parameter, &target, "is for an input that is not indexed".to_string())),
    _ => {}
  }

  // a default of the patch that could not be used has its own error
  let default = match target.index {
    Some(index) => input.values.iter().find(|value| value.index == index).map(|value| value.value),
    None => input.default.or(input.port.unit_default),
  };
  let has_cable = match target.index {
    Some(index) => input.connections.iter().any(|connection| connection.index == Some(index)),
    None => !input.connections.is_empty(),
  };
  if default.is_none() && (graph.defaults.contains_key(&parameter.port) || (has_cable && is_variadic)) {
    return Ok(None);
  }
  let Some(default) = default else {
    let problem = format!("has no default: give '{}' a value in the defaults of the patch", parameter.port);
    return Err(invalid(parameter, &target, problem));
  };
  let values = match default {
    Constant::Bool(default) => toggle_values(parameter, default),
    Constant::Number(default) => number_values(parameter, default, input.port.range),
    Constant::Choice(default) => choice_values(parameter, default, &input.port.value_type),
  }
  .map_err(|problem| invalid(parameter, &target, problem))?;

  if has_cable {
    let message = format!("parameter '{}' has no effect while a cable feeds '{}'", parameter.id, parameter.port);
    let warning = Diagnostic::warning(DiagnosticCode::ParameterWithoutEffect, message);
    warnings.push(warning.at_port(&target.node, &target.port));
  }
  warnings.extend(range_warning(parameter, &target, &values, input.port.range));

  Ok(Some(AnalyzedParameter {
    id: parameter.id.clone(),
    name: parameter.name.clone(),
    node: target.node,
    port: target.port,
    index: target.index,
    values,
  }))
}

fn target_of(parameter: &Parameter) -> Result<PortRef, Diagnostic> {
  let error = |problem: String| {
    let message = format!("parameter '{}': invalid port '{}': {problem}", parameter.id, parameter.port);
    Diagnostic::new(DiagnosticCode::InvalidParameter, message)
  };
  parameter.port.parse::<PortRef>().map_err(|problem| error(problem.to_string()))
}

/// The ports that accept `defaults`.
fn exposable_input<'a>(parameter: &Parameter, node: &'a AnalyzedNode, port: &str) -> Result<&'a ResolvedInput, Diagnostic> {
  let Some(input) = node.inputs.iter().find(|input| input.port.name == port) else {
    let message = format!("node '{}' has no input port '{port}', so it cannot have the parameter '{}'", node.id, parameter.id);
    return Err(Diagnostic::new(DiagnosticCode::UnknownPort, message).at_port(&node.id, port));
  };
  let is_exposable = accepts_defaults(&node.behavior)
    && matches!(input.port.kind, ValueKind::Parameter | ValueKind::Number)
    && (matches!(input.port.value_type.name.as_str(), "f32" | "bool") || input.port.value_type.options.is_some());
  if is_exposable {
    Ok(input)
  } else {
    let message = format!(
      "parameter '{}' cannot expose '{}.{port}': only the f32, bool and enum parameter inputs of units and the inputs of value operators can be automated",
      parameter.id, node.id
    );
    Err(Diagnostic::new(DiagnosticCode::InvalidParameter, message).at_port(&node.id, port))
  }
}

fn toggle_values(parameter: &Parameter, default: bool) -> Result<ParameterValues, String> {
  if has_number_settings(parameter) {
    return Err("is a switch, which has no 'range', 'unit' or 'skew'".to_string());
  }
  Ok(ParameterValues::Toggle { default })
}

fn choice_values(parameter: &Parameter, default: u32, value_type: &ValueType) -> Result<ParameterValues, String> {
  if has_number_settings(parameter) {
    return Err("is a choice, which has no 'range', 'unit' or 'skew'".to_string());
  }
  let options = value_type.options.clone().unwrap_or_default();
  Ok(ParameterValues::Choice { default, options, type_path: value_type.path.clone() })
}

fn has_number_settings(parameter: &Parameter) -> bool {
  parameter.range.is_some() || parameter.skew.is_some() || parameter.unit.is_some()
}

fn number_values(parameter: &Parameter, default: f32, port_range: Option<ValueRange>) -> Result<ParameterValues, String> {
  let range = match &parameter.range {
    Some([low, high]) => ordered([as_f32(low), as_f32(high)])
      .ok_or_else(|| format!("needs a 'range' that goes from a smaller to a larger number, found [{low}, {high}]"))?,
    None => port_range
      .and_then(|ValueRange([low, high])| ordered([low? as f32, high? as f32]))
      .ok_or_else(|| format!("needs a 'range': '{}' has none with both ends", parameter.port))?,
  };
  let skew = parameter.skew.as_ref().map_or(1.0, as_f32);
  if !(skew.is_finite() && skew > 0.0) {
    return Err("needs a 'skew' above 0".to_string());
  }
  let [low, high] = range;
  if !(low..=high).contains(&default) {
    return Err(format!("starts at {default}, outside its range [{low}, {high}]"));
  }
  Ok(ParameterValues::Number { default, range, skew, unit: parameter.unit.clone() })
}

fn range_warning(
  parameter: &Parameter,
  target: &PortRef,
  values: &ParameterValues,
  port_range: Option<ValueRange>,
) -> Option<Diagnostic> {
  let ParameterValues::Number { range: [low, high], .. } = values else { return None };
  let ValueRange([minimum, maximum]) = port_range?;
  let is_beyond = minimum.is_some_and(|minimum| *low < minimum as f32) || maximum.is_some_and(|maximum| *high > maximum as f32);
  is_beyond.then(|| {
    let message = format!(
      "parameter '{}' goes from {low} to {high}, beyond the range {} of the port",
      parameter.id,
      port_range.expect("checked above")
    );
    Diagnostic::warning(DiagnosticCode::ParameterOutOfRange, message).at_port(&target.node, &target.port)
  })
}

/// Ids are written like `filter_cutoff`, and a host has to be able to tell them apart.
fn id_errors(parameters: &[Parameter]) -> Vec<Diagnostic> {
  let mut ids = HashSet::new();
  let mut hashes: HashMap<u32, &str> = HashMap::new();
  parameters
    .iter()
    .filter_map(|parameter| {
      let id = parameter.id.as_str();
      let error = |code, message: String| Some(Diagnostic::new(code, message));
      if !is_valid_id(id) {
        let message = format!("parameter id '{id}' is not valid: start with a lowercase letter, then use lowercase letters, digits and '_'");
        return error(DiagnosticCode::InvalidParameter, message);
      }
      if !ids.insert(id) {
        return error(DiagnosticCode::DuplicateParameterId, format!("duplicate parameter id '{id}'"));
      }
      let other = hashes.insert(host_hash(id), id)?;
      let message = format!("parameter ids '{other}' and '{id}' have the same hash, which is what a host knows them by: rename one");
      error(DiagnosticCode::DuplicateParameterId, message)
    })
    .collect()
}

fn shared_port_errors(parameters: &[Parameter]) -> Vec<Diagnostic> {
  let mut exposed: HashMap<&str, &str> = HashMap::new();
  parameters
    .iter()
    .filter_map(|parameter| {
      let other = exposed.insert(&parameter.port, &parameter.id)?;
      let message = format!("parameters '{other}' and '{}' both expose '{}'", parameter.id, parameter.port);
      let error = Diagnostic::new(DiagnosticCode::InvalidParameter, message);
      Some(match parameter.port.split_once('.') {
        Some((node, port)) => error.at_port(node, port),
        None => error,
      })
    })
    .collect()
}

fn invalid(parameter: &Parameter, target: &PortRef, problem: String) -> Diagnostic {
  let message = format!("parameter '{}' {problem}", parameter.id);
  Diagnostic::new(DiagnosticCode::InvalidParameter, message).at_port(&target.node, &target.port)
}

fn is_valid_id(id: &str) -> bool {
  id.starts_with(|first: char| first.is_ascii_lowercase())
    && id.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

/// The number CLAP and VST3 hosts get for an id, computed as `nice-plug` does.
fn host_hash(id: &str) -> u32 {
  let hash = id.bytes().fold(0u32, |hash, byte| hash.wrapping_mul(31).wrapping_add(u32::from(byte)));
  hash & !(1 << 31)
}

fn ordered([low, high]: [f32; 2]) -> Option<[f32; 2]> {
  (low.is_finite() && high.is_finite() && low < high).then_some([low, high])
}

fn as_f32(number: &serde_json::Number) -> f32 {
  number.as_f64().map_or(f32::NAN, |number| number as f32)
}
