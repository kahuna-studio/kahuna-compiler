use syn::{BinOp, Expr, ExprCall, Ident, UnOp};

use crate::model::declaration::port_range::PortRange;

/// How the range of a value operator's output follows from the ranges of its inputs, e.g. `a + b`.
/// The rule is the interval counterpart of the function: it takes ranges where the function takes values.
#[derive(Debug, Clone, PartialEq)]
pub enum RangeRule {
  /// The range of an input; of all its connections together if it takes several.
  Port(String),
  /// The first operand of a folded operator.
  Left,
  /// The second operand of a folded operator.
  Right,
  /// A range that does not depend on the inputs; a number is the range from itself to itself.
  Fixed(PortRange),
  Negate(Box<RangeRule>),
  Add(Box<RangeRule>, Box<RangeRule>),
  Subtract(Box<RangeRule>, Box<RangeRule>),
  Multiply(Box<RangeRule>, Box<RangeRule>),
  Min(Box<RangeRule>, Box<RangeRule>),
  Max(Box<RangeRule>, Box<RangeRule>),
  /// Everything any of the ranges covers.
  Hull(Vec<RangeRule>),
}

/// What a name in a rule stands for.
pub(crate) type Names<'a> = dyn Fn(&Ident) -> Option<RangeRule> + 'a;

const EXPECTED: &str = "expected a range rule: the names of numeric inputs and numbers, combined with `+`, `-`, `*`, \
  `min(a, b)`, `max(a, b)` and `hull(..)`, or a fixed range like `-1.0..=1.0`";

impl RangeRule {
  pub(crate) fn parse(expression: &Expr, names: &Names) -> syn::Result<Self> {
    let operand = |expression: &Expr| Self::parse(expression, names).map(Box::new);
    match expression {
      Expr::Range(_) => PortRange::parse(expression).map(RangeRule::Fixed),
      Expr::Lit(_) => number(expression),
      Expr::Paren(parenthesized) => Self::parse(&parenthesized.expr, names),
      Expr::Group(group) => Self::parse(&group.expr, names),
      Expr::Path(path) => path.path.get_ident().and_then(names).ok_or_else(|| error(expression)),
      Expr::Unary(unary) if matches!(unary.op, UnOp::Neg(_)) => Ok(RangeRule::Negate(operand(&unary.expr)?)),
      Expr::Binary(binary) => {
        let combine = match binary.op {
          BinOp::Add(_) => RangeRule::Add,
          BinOp::Sub(_) => RangeRule::Subtract,
          BinOp::Mul(_) => RangeRule::Multiply,
          _ => return Err(error(expression)),
        };
        Ok(combine(operand(&binary.left)?, operand(&binary.right)?))
      }
      Expr::Call(call) => function_call(call, names),
      _ => Err(error(expression)),
    }
  }
}

fn function_call(call: &ExprCall, names: &Names) -> syn::Result<RangeRule> {
  let Expr::Path(function) = call.func.as_ref() else {
    return Err(error(call.func.as_ref()));
  };
  let mut arguments =
    call.args.iter().map(|argument| RangeRule::parse(argument, names)).collect::<syn::Result<Vec<_>>>()?;

  if function.path.is_ident("hull") && !arguments.is_empty() {
    return Ok(RangeRule::Hull(arguments));
  }
  let combine = if function.path.is_ident("min") {
    RangeRule::Min
  } else if function.path.is_ident("max") {
    RangeRule::Max
  } else {
    return Err(error(call.func.as_ref()));
  };
  match (arguments.pop(), arguments.pop(), arguments.is_empty()) {
    (Some(second), Some(first), true) => Ok(combine(Box::new(first), Box::new(second))),
    _ => Err(error(call.func.as_ref())),
  }
}

fn number(expression: &Expr) -> syn::Result<RangeRule> {
  let value = match crate::literal_value(expression) {
    Some(crate::LiteralValue::Float(value)) => value,
    Some(crate::LiteralValue::Integer(value)) => value as f64,
    _ => return Err(error(expression)),
  };
  Ok(RangeRule::Fixed(PortRange { low: Some(value), high: Some(value) }))
}

fn error(expression: &Expr) -> syn::Error {
  syn::Error::new_spanned(expression, EXPECTED)
}
