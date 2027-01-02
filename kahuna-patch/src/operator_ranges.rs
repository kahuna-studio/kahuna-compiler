//! The ranges of the outputs of value operators: their `RangeRule`, evaluated with the ranges of their inputs.

use std::collections::BTreeMap;

use crate::analysis::{AnalyzedNode, Behavior, Operand, ResolvedInput};
use crate::catalog::{Arity, CallStyle, RangeRule, ValueRange};

/// The range of the output of the operator `node`, from the ranges of its inputs and of the outputs
/// that feed them. `None` if the node has no rule or if nothing is known about either side.
pub(crate) fn operator_range(
  node: &AnalyzedNode,
  inputs: &BTreeMap<String, ValueRange>,
  outputs: &BTreeMap<String, ValueRange>,
) -> Option<ValueRange> {
  let Behavior::Unit { spec } = &node.behavior else { return None };
  let rule = spec.range_rule.as_ref()?;
  let operands = Operands { node, inputs, outputs };

  let range = match spec.call_style {
    CallStyle::ValueOperator { fold: true } => operands
      .connections(node.inputs.first()?)
      .into_iter()
      .reduce(|left, right| operands.evaluate(rule, Some((left, right))))?,
    _ => operands.evaluate(rule, None),
  };
  range.known()
}

struct Operands<'a> {
  node: &'a AnalyzedNode,
  inputs: &'a BTreeMap<String, ValueRange>,
  outputs: &'a BTreeMap<String, ValueRange>,
}

impl Operands<'_> {
  fn evaluate(&self, rule: &RangeRule, fold: Option<(Interval, Interval)>) -> Interval {
    let of = |rule: &RangeRule| self.evaluate(rule, fold);
    match rule {
      RangeRule::Port(name) => self.port(name),
      RangeRule::Left => fold.map_or(Interval::ALL, |(left, _)| left),
      RangeRule::Right => fold.map_or(Interval::ALL, |(_, right)| right),
      RangeRule::Fixed(range) => Interval::from(*range),
      RangeRule::Negate(operand) => of(operand).negate(),
      RangeRule::Add(left, right) => of(left).add(of(right)),
      RangeRule::Subtract(left, right) => of(left).add(of(right).negate()),
      RangeRule::Multiply(left, right) => of(left).multiply(of(right)),
      RangeRule::Min(left, right) => of(left).min(of(right)),
      RangeRule::Max(left, right) => of(left).max(of(right)),
      RangeRule::Hull(operands) => operands.iter().map(of).reduce(Interval::hull).unwrap_or(Interval::ALL),
    }
  }

  fn port(&self, name: &str) -> Interval {
    self
      .node
      .inputs
      .iter()
      .find(|input| input.port.name == name)
      .and_then(|input| self.connections(input).into_iter().reduce(Interval::hull))
      .unwrap_or(Interval::ALL)
  }

  /// One range per cable or value of an input that takes several, else the one of the input.
  fn connections(&self, input: &ResolvedInput) -> Vec<Interval> {
    let port = format!("{}.{}", self.node.id, input.port.name);
    if input.port.arity != Arity::Variadic {
      return vec![Interval::from_known(self.inputs.get(&port))];
    }
    input
      .operands()
      .into_iter()
      .map(|operand| match operand {
        Operand::Cable(connection) => {
          let key = format!("{}.{}", connection.source.node_id, connection.source.port_name);
          Interval::from_known(self.outputs.get(&key))
        }
        // the range of a value is already that of its index
        Operand::Value(value) => Interval::from_known(self.inputs.get(&format!("{port}[{}]", value.index))),
      })
      .collect()
  }
}

/// A range with infinite bounds for its open sides, to calculate with.
#[derive(Debug, Clone, Copy)]
struct Interval {
  low: f64,
  high: f64,
}

impl Interval {
  const ALL: Interval = Interval { low: f64::NEG_INFINITY, high: f64::INFINITY };

  fn from_known(range: Option<&ValueRange>) -> Self {
    range.map_or(Self::ALL, |range| Self::from(*range))
  }

  /// `None` if both sides are open. Adding zero turns `-0.0` into `0.0`.
  fn known(self) -> Option<ValueRange> {
    let bound = |value: f64| value.is_finite().then_some(value + 0.0);
    let range = ValueRange([bound(self.low), bound(self.high)]);
    (range.0 != [None, None]).then_some(range)
  }

  fn negate(self) -> Self {
    Interval { low: -self.high, high: -self.low }
  }

  fn add(self, other: Self) -> Self {
    Interval { low: self.low + other.low, high: self.high + other.high }
  }

  /// The smallest and largest product of the bounds. An open side times zero is zero.
  fn multiply(self, other: Self) -> Self {
    let product = |a: f64, b: f64| if a == 0.0 || b == 0.0 { 0.0 } else { a * b };
    let products = [
      product(self.low, other.low),
      product(self.low, other.high),
      product(self.high, other.low),
      product(self.high, other.high),
    ];
    Interval {
      low: products.into_iter().fold(f64::INFINITY, f64::min),
      high: products.into_iter().fold(f64::NEG_INFINITY, f64::max),
    }
  }

  fn min(self, other: Self) -> Self {
    Interval { low: self.low.min(other.low), high: self.high.min(other.high) }
  }

  fn max(self, other: Self) -> Self {
    Interval { low: self.low.max(other.low), high: self.high.max(other.high) }
  }

  fn hull(self, other: Self) -> Self {
    Interval { low: self.low.min(other.low), high: self.high.max(other.high) }
  }
}

impl From<ValueRange> for Interval {
  fn from(ValueRange([low, high]): ValueRange) -> Self {
    Interval { low: low.unwrap_or(f64::NEG_INFINITY), high: high.unwrap_or(f64::INFINITY) }
  }
}
