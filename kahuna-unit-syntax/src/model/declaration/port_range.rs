use std::fmt;

use crate::literal_value;
use crate::DefaultValue;
use crate::LiteralValue;
use syn::Expr;

/// The values a numeric port is meant for. A missing bound leaves that side open. Ports whose types
/// fit connect whatever their ranges are, and nothing is clamped on the way.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PortRange {
  pub low: Option<f64>,
  pub high: Option<f64>,
}

impl PortRange {
  /// The range a value type stands for by its name, so ports don't have to repeat it. Only the
  /// name as written counts: the sources are read without resolving type aliases.
  pub fn implied_by(value_type: &str) -> Option<Self> {
    match value_type {
      "Unipolar" => Some(Self::closed(0.0, 1.0)),
      "Bipolar" => Some(Self::closed(-1.0, 1.0)),
      "Frequency" => Some(Self::closed(0.0, 20_000.0)),
      _ => None,
    }
  }

  /// Both bounds are inclusive.
  pub fn contains(self, value: f64) -> bool {
    self.low.is_none_or(|low| value >= low) && self.high.is_none_or(|high| value <= high)
  }

  /// A default that is written down must be a value the port is meant for.
  pub(crate) fn check_default(self, default: &DefaultValue) -> syn::Result<()> {
    let value = match default.literal {
      LiteralValue::Float(value) => value,
      LiteralValue::Integer(value) => value as f64,
      LiteralValue::Bool(_) => return Ok(()),
    };
    if self.contains(value) {
      return Ok(());
    }
    let message = format!("the default {value} is outside the range {self} of the port");
    Err(syn::Error::new_spanned(&default.expression, message))
  }

  /// `[low, high]`, as manifests write it.
  pub fn bounds(self) -> [Option<f64>; 2] {
    [self.low, self.high]
  }

  /// `0.0..=1.0`, `0.0..` or `..=1.0`, with literal bounds.
  pub(crate) fn parse(expression: &Expr) -> syn::Result<Self> {
    let error = || {
      syn::Error::new_spanned(
        expression,
        "expected a range with literal bounds, low below high, e.g. `0.0..=1.0`, `0.0..` or `..=1.0`",
      )
    };
    let Expr::Range(range) = expression else {
      return Err(error());
    };
    let bound = |bound: Option<&Expr>| match bound.map(literal_value) {
      None => Ok(None),
      Some(Some(LiteralValue::Float(value))) => Ok(Some(value)),
      Some(Some(LiteralValue::Integer(value))) => Ok(Some(value as f64)),
      Some(_) => Err(error()),
    };
    match (bound(range.start.as_deref())?, bound(range.end.as_deref())?) {
      (None, None) => Err(error()),
      (Some(low), Some(high)) if low >= high => Err(error()),
      (low, high) => Ok(Self { low, high }),
    }
  }

  fn closed(low: f64, high: f64) -> Self {
    Self { low: Some(low), high: Some(high) }
  }
}

/// As a unit declares it: `0..=1`, `0..` or `..=1`.
impl fmt::Display for PortRange {
  fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
    if let Some(low) = self.low {
      write!(formatter, "{low}")?;
    }
    formatter.write_str("..")?;
    if let Some(high) = self.high {
      write!(formatter, "={high}")?;
    }
    Ok(())
  }
}
