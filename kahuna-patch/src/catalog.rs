use std::collections::HashMap;

use std::fmt;

use serde::{Deserialize, Serialize};

pub trait UnitCatalog {
  fn find(&self, unit: &str) -> Option<&UnitSpec>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ValueKind {
  Events,
  Signal,
  Parameter,
  /// Ports of value operators only: an audio signal or a parameter, whichever is connected.
  /// Never the kind of a buffer; an operator's output resolves to `Signal` or `Parameter`.
  Number,
}

impl ValueKind {
  /// Whether a port of this kind takes a connection from a buffer of `source` kind.
  pub fn accepts(self, source: ValueKind) -> bool {
    self == source || (self == ValueKind::Number && matches!(source, ValueKind::Signal | ValueKind::Parameter))
  }
}

/// What a wire carries besides its kind: the type of each event, sample or parameter value.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ValueType {
  /// What decides whether two ports fit, and what error messages call the type: the name as written
  /// in the unit, with `Unipolar`, `Bipolar` and `Frequency` as `f32`, which they are aliases of. Two different
  /// types with the same name pass here and are stopped by rustc when the generated crate is built.
  pub name: String,
  /// How generated code names the type. For the port of a unit it is the alias the unit macro defines,
  /// e.g. `kahuna_std::modules::noise::NoiseColorValue`, since the type itself may not be in scope there.
  pub path: String,
  /// Enum types only: the names of the variants, in the order of the source.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub options: Option<Vec<String>>,
}

impl ValueType {
  pub fn new(name: &str, path: &str) -> Self {
    Self { name: name.to_string(), path: path.to_string(), options: None }
  }

  pub fn f32() -> Self {
    Self::new("f32", "f32")
  }

  pub fn midi_event() -> Self {
    Self::new("MidiEvent", "MidiEvent")
  }

  pub fn matches(&self, other: &ValueType) -> bool {
    self.name == other.name
  }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Arity {
  Required,
  Optional,
  Variadic,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PortSpec {
  pub name: String,
  pub kind: ValueKind,
  pub value_type: ValueType,
  pub arity: Arity,
  /// Variadic ports only.
  pub min_connections: usize,
  /// Value operator inputs only: what the generated code passes when the port is unconnected.
  /// (Modules resolve their own defaults.)
  pub default: Option<f32>,
  /// Inputs of modules only: the default the unit resolves itself, to derive the ranges and the parameters
  /// of a patch.
  pub unit_default: Option<Constant>,
  /// The values a numeric port is meant for. It does not decide what connects.
  pub range: Option<ValueRange>,
}

/// A value of an input port that has no connection.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum Constant {
  Number(f32),
  Bool(bool),
  /// The index of a variant in the options of an enum type.
  Choice(u32),
}

/// `[low, high]`, both inclusive, `None` for an open side.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ValueRange(pub [Option<f64>; 2]);

impl ValueRange {
  pub fn contains(&self, value: f64) -> bool {
    let [low, high] = self.0;
    low.is_none_or(|low| value >= low) && high.is_none_or(|high| value <= high)
  }
}

/// As units declare it: `0..=1`, `0..` or `..=1`.
impl fmt::Display for ValueRange {
  fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
    let [low, high] = self.0;
    if let Some(low) = low {
      write!(formatter, "{low}")?;
    }
    formatter.write_str("..")?;
    if let Some(high) = high {
      write!(formatter, "={high}")?;
    }
    Ok(())
  }
}

/// How the generated code invokes `process` on a unit.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum CallStyle {
  /// `unit.process(&input, &mut output)`
  Converter,
  /// `unit.process(&<Unit as KahunaModule>::Inputs::new(..), &mut <Unit as KahunaModule>::Outputs::new(..))`
  Module,
  /// `region.process(inputs.., &mut lane_outputs..)`, once per block, outside the lanes.
  Region,
  /// No instance: `out[frame] = operator(input_0[frame], ..)`, once per sample for an audio
  /// signal output, once per block for a parameter output. A folded operator is applied
  /// pairwise over all connections of its one variadic input.
  ValueOperator { fold: bool },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UnitSpec {
  /// What the IDE builds node ids from, e.g. `adsr` for `adsr_0`: the unit's id, or the id with its
  /// library and an underscore as prefix where two libraries have a unit with that id
  /// (`self_sine`, `kahuna-std_sine`).
  // Read by the IDE; the compiler itself only resolves it.
  pub short_name: String,
  pub type_path: String,
  pub call_style: CallStyle,
  pub inputs: Vec<PortSpec>,
  pub outputs: Vec<PortSpec>,
  /// Value operators only: how the range of the output follows from those of the inputs.
  pub range_rule: Option<RangeRule>,
}

/// The interval counterpart of a value operator: it takes ranges where the operator takes values.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RangeRule {
  /// The range of an input; of all its connections together if it takes several.
  Port(String),
  /// The first operand of a folded operator.
  Left,
  /// The second operand of a folded operator.
  Right,
  /// A range that does not depend on the inputs.
  Fixed(ValueRange),
  Negate(Box<RangeRule>),
  Add(Box<RangeRule>, Box<RangeRule>),
  Subtract(Box<RangeRule>, Box<RangeRule>),
  Multiply(Box<RangeRule>, Box<RangeRule>),
  Min(Box<RangeRule>, Box<RangeRule>),
  Max(Box<RangeRule>, Box<RangeRule>),
  /// Everything any of the ranges covers.
  Hull(Vec<RangeRule>),
}

/// The compiler writes the catalog into hosts that analyse patches themselves, so it can be serialized.
#[derive(Debug, Serialize, Deserialize)]
pub struct StaticCatalog {
  units: HashMap<String, UnitSpec>,
}

impl StaticCatalog {
  pub fn new(units: impl IntoIterator<Item = (String, UnitSpec)>) -> Self {
    Self {
      units: units.into_iter().collect(),
    }
  }

  /// Every unit with what patches call it, sorted by that.
  pub fn units(&self) -> Vec<(&str, &UnitSpec)> {
    let mut units = self.units.iter().map(|(unit, spec)| (unit.as_str(), spec)).collect::<Vec<_>>();
    units.sort_by_key(|(unit, _)| *unit);
    units
  }
}

impl UnitCatalog for StaticCatalog {
  fn find(&self, unit: &str) -> Option<&UnitSpec> {
    self.units.get(unit)
  }
}

impl PortSpec {
  pub fn required(name: &str, kind: ValueKind, value_type: ValueType) -> Self {
    Self::with_arity(name, kind, value_type, Arity::Required)
  }

  fn with_arity(name: &str, kind: ValueKind, value_type: ValueType, arity: Arity) -> Self {
    Self {
      name: name.to_string(),
      kind,
      value_type,
      arity,
      min_connections: 0,
      default: None,
      unit_default: None,
      range: None,
    }
  }
}
