//! What an editor needs to know to draw and connect the nodes of a patch, as printed by
//! `kahuna-compiler catalog`.

use serde::Serialize;
use serde_json::Value as Json;

use kahuna_unit_syntax::PortRange;

use kahuna_patch::analysis::interface_ports;
use kahuna_patch::catalog::{Arity, CallStyle, PortSpec, UnitSpec, ValueKind};
use kahuna_patch::patch_graph::{InterfaceKind, MergeMode};

use crate::compilation_steps::library_manifest_generator::library_manifest::PortDirection;
use crate::compilation_steps::library_resolver::library_resolver::ResolvedLibraries;

#[derive(Debug, Serialize)]
pub struct CatalogDescription {
  /// The units patches can use, sorted by the way patches refer to them.
  pub units: Vec<UnitDescription>,
  pub interfaces: Vec<InterfaceDescription>,
  pub merge: MergeDescription,
  /// Units of the libraries that patches can't use yet.
  pub unsupported_units: Vec<UnsupportedUnit>,
}

#[derive(Debug, Serialize)]
pub struct UnitDescription {
  /// As patches refer to it, e.g. `kahuna-std/adsr`.
  pub unit: String,
  /// The `kind` of a node that uses the unit.
  pub kind: NodeKind,
  /// What node ids are built from, e.g. `adsr` for `adsr_0`.
  pub short_name: String,
  pub inputs: Vec<PortDescription>,
  pub outputs: Vec<PortDescription>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeKind {
  Module,
  Converter,
  Operator,
  Region,
}

#[derive(Debug, Serialize)]
pub struct InterfaceDescription {
  pub interface: InterfaceKind,
  pub inputs: Vec<PortDescription>,
  pub outputs: Vec<PortDescription>,
}

#[derive(Debug, Serialize)]
pub struct MergeDescription {
  pub modes: Vec<MergeMode>,
  pub inputs: Vec<PortDescription>,
  pub outputs: Vec<PortDescription>,
}

#[derive(Debug, Serialize)]
pub struct PortDescription {
  pub name: String,
  /// Absent for the ports of a merge, which take the kind of what is connected.
  #[serde(skip_serializing_if = "Option::is_none")]
  pub kind: Option<PortKind>,
  /// Absent for the ports of a merge, which take the type of what is connected.
  #[serde(skip_serializing_if = "Option::is_none")]
  pub value_type: Option<String>,
  /// Ports of an enum type only: its variants in source order.
  #[serde(skip_serializing_if = "Option::is_none")]
  pub options: Option<Vec<String>>,
  /// Inputs only.
  #[serde(skip_serializing_if = "Option::is_none")]
  pub arity: Option<PortArity>,
  /// Variadic inputs only.
  #[serde(skip_serializing_if = "Option::is_none")]
  pub min_connections: Option<usize>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub default: Option<Json>,
  /// `[low, high]` of numeric ports, `null` for an open side; absent if all values are fine.
  #[serde(skip_serializing_if = "Option::is_none")]
  pub range: Option<[Option<f64>; 2]>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PortKind {
  Event,
  Signal,
  Parameter,
  /// Takes a signal or a parameter.
  Number,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PortArity {
  Required,
  Optional,
  Variadic,
}

#[derive(Debug, Serialize)]
pub struct UnsupportedUnit {
  pub unit: String,
  pub reason: String,
}

pub fn describe_libraries(resolved: &ResolvedLibraries) -> CatalogDescription {
  CatalogDescription {
    units: resolved
      .catalog
      .units()
      .into_iter()
      .map(|(unit, spec)| describe_unit(unit, spec, resolved))
      .collect(),
    interfaces: InterfaceKind::ALL.into_iter().map(describe_interface).collect(),
    merge: describe_merge(),
    unsupported_units: resolved.unsupported_units.iter().map(|report| describe_unsupported(report)).collect(),
  }
}

fn describe_unit(unit: &str, spec: &UnitSpec, resolved: &ResolvedLibraries) -> UnitDescription {
  let library = unit.split_once('/').map_or(unit, |(library, _)| library);
  let options = |port: &PortSpec| resolved.enum_options.get(&(library.to_string(), port.value_type.name.clone())).cloned();
  let hint = |direction, port: &PortSpec| resolved.port_hints.get(&(unit.to_string(), direction, port.name.clone()));
  let input = |port: &PortSpec| {
    let hint = hint(PortDirection::Input, port);
    PortDescription {
      default: hint.and_then(|hint| hint.default.clone()),
      range: hint.and_then(|hint| hint.range),
      options: options(port),
      ..describe_input(port)
    }
  };
  let output = |port: &PortSpec| PortDescription {
    range: hint(PortDirection::Output, port).and_then(|hint| hint.range),
    options: options(port),
    ..describe_output(port)
  };
  UnitDescription {
    unit: unit.to_string(),
    kind: match spec.call_style {
      CallStyle::Module => NodeKind::Module,
      CallStyle::Converter => NodeKind::Converter,
      CallStyle::Region => NodeKind::Region,
      CallStyle::ValueOperator { .. } => NodeKind::Operator,
    },
    short_name: spec.short_name.clone(),
    inputs: spec.inputs.iter().map(input).collect(),
    outputs: spec.outputs.iter().map(output).collect(),
  }
}

fn describe_interface(interface: InterfaceKind) -> InterfaceDescription {
  let (inputs, outputs) = interface_ports(interface);
  InterfaceDescription {
    interface,
    inputs: inputs.iter().map(describe_input).map(with_audio_range).collect(),
    outputs: outputs.iter().map(describe_output).map(with_audio_range).collect(),
  }
}

/// The signals of the interfaces are audio, which no unit source declares.
fn with_audio_range(port: PortDescription) -> PortDescription {
  let range = (port.kind == Some(PortKind::Signal)).then(|| PortRange::implied_by("Bipolar")).flatten();
  PortDescription { range: range.map(PortRange::bounds), ..port }
}

fn describe_merge() -> MergeDescription {
  MergeDescription {
    modes: MergeMode::ALL.to_vec(),
    inputs: vec![PortDescription { arity: Some(PortArity::Required), ..untyped_port("in") }],
    outputs: vec![untyped_port("out")],
  }
}

fn describe_input(port: &PortSpec) -> PortDescription {
  PortDescription {
    arity: Some(match port.arity {
      Arity::Required => PortArity::Required,
      Arity::Optional => PortArity::Optional,
      Arity::Variadic => PortArity::Variadic,
    }),
    min_connections: (port.arity == Arity::Variadic).then_some(port.min_connections),
    ..describe_output(port)
  }
}

fn describe_output(port: &PortSpec) -> PortDescription {
  PortDescription {
    kind: Some(match port.kind {
      ValueKind::Events => PortKind::Event,
      ValueKind::Signal => PortKind::Signal,
      ValueKind::Parameter => PortKind::Parameter,
      ValueKind::Number => PortKind::Number,
    }),
    value_type: Some(port.value_type.name.clone()),
    ..untyped_port(&port.name)
  }
}

fn untyped_port(name: &str) -> PortDescription {
  PortDescription {
    name: name.to_string(),
    kind: None,
    value_type: None,
    options: None,
    arity: None,
    min_connections: None,
    default: None,
    range: None,
  }
}

/// The resolver reports an unusable unit as `{unit}: {reason}`.
fn describe_unsupported(report: &str) -> UnsupportedUnit {
  let (unit, reason) = report.split_once(": ").unwrap_or((report, ""));
  UnsupportedUnit { unit: unit.to_string(), reason: reason.to_string() }
}
