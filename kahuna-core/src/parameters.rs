//! The values of a patch that a host can automate, shared between the thread that sets them and the patch
//! that reads them.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use serde::Deserialize;

/// What is known about a parameter of a compiled patch.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ParameterDescriptor {
  /// What saved host projects refer to the parameter by.
  pub id: &'static str,
  pub name: &'static str,
  pub kind: ParameterKind,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ParameterKind {
  /// `range` is `[low, high]`. A knob at `position`, from 0 to 1, stands for
  /// `low + (high - low) * position^(1 / skew)`.
  Number { default: f32, range: [f32; 2], skew: f32, unit: Option<&'static str> },
  Toggle { default: bool },
  /// One of `options`, by its index.
  Choice { default: u32, options: &'static [&'static str] },
}

/// The value of a parameter, written as a number, as `true` or `false`, or as `{ "choice": index }`.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(untagged)]
pub enum ParameterValue {
  Number(f32),
  Toggle(bool),
  Choice { choice: u32 },
}

/// The values of the parameters of one patch, in the order of the patch. Clones share the values. Reading
/// and writing neither locks nor allocates.
#[derive(Debug, Clone, Default)]
pub struct PatchParameters {
  slots: Arc<[Slot]>,
}

#[derive(Debug)]
struct Slot {
  kind: ParameterKind,
  /// The bits of the `f32`, 0 and 1 for a toggle, or the index of a choice.
  bits: AtomicU32,
}

impl PatchParameters {
  /// Every parameter starts at its default.
  pub fn new(kinds: impl IntoIterator<Item = ParameterKind>) -> Self {
    let slots = kinds.into_iter().map(Slot::new).collect();
    Self { slots }
  }

  pub fn of(descriptors: &[ParameterDescriptor]) -> Self {
    Self::new(descriptors.iter().map(|descriptor| descriptor.kind))
  }

  pub fn len(&self) -> usize {
    self.slots.len()
  }

  pub fn is_empty(&self) -> bool {
    self.slots.is_empty()
  }

  /// Sets the parameter at `index`, a number limited to its range. `false` if there is no such parameter,
  /// if it takes another kind of value, if the number is not finite or if there is no such choice.
  pub fn set(&self, index: usize, value: ParameterValue) -> bool {
    let Some(slot) = self.slots.get(index) else { return false };
    let bits = match (slot.kind, value) {
      (ParameterKind::Number { range: [low, high], .. }, ParameterValue::Number(number)) if number.is_finite() => {
        number.clamp(low, high).to_bits()
      }
      (ParameterKind::Toggle { .. }, ParameterValue::Toggle(flag)) => u32::from(flag),
      (ParameterKind::Choice { options, .. }, ParameterValue::Choice { choice }) if (choice as usize) < options.len() => choice,
      _ => return false,
    };
    slot.bits.store(bits, Ordering::Relaxed);
    true
  }

  /// The value of the parameter at `index`. Panics if there is none, as `number`, `toggle` and
  /// `choice` do.
  pub fn value(&self, index: usize) -> ParameterValue {
    match self.slots[index].kind {
      ParameterKind::Number { .. } => ParameterValue::Number(self.number(index)),
      ParameterKind::Toggle { .. } => ParameterValue::Toggle(self.toggle(index)),
      ParameterKind::Choice { .. } => ParameterValue::Choice { choice: self.choice(index) },
    }
  }

  pub fn number(&self, index: usize) -> f32 {
    f32::from_bits(self.slots[index].bits.load(Ordering::Relaxed))
  }

  pub fn toggle(&self, index: usize) -> bool {
    self.slots[index].bits.load(Ordering::Relaxed) != 0
  }

  /// The index of the chosen option.
  pub fn choice(&self, index: usize) -> u32 {
    self.slots[index].bits.load(Ordering::Relaxed)
  }
}

impl Slot {
  fn new(kind: ParameterKind) -> Self {
    let bits = match kind {
      ParameterKind::Number { default, .. } => default.to_bits(),
      ParameterKind::Toggle { default } => u32::from(default),
      ParameterKind::Choice { default, .. } => default,
    };
    Self { kind, bits: AtomicU32::new(bits) }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  const CUTOFF: ParameterKind = ParameterKind::Number { default: 500.0, range: [20.0, 1000.0], skew: 1.0, unit: None };

  #[test]
  fn parameters_start_at_their_defaults_and_clones_share_the_values() {
    let parameters = PatchParameters::new([CUTOFF, ParameterKind::Toggle { default: true }]);
    let shared = parameters.clone();

    assert_eq!((shared.number(0), shared.toggle(1)), (500.0, true));
    assert!(parameters.set(0, ParameterValue::Number(100.0)));
    assert!(parameters.set(1, ParameterValue::Toggle(false)));

    assert_eq!(shared.value(0), ParameterValue::Number(100.0));
    assert_eq!(shared.value(1), ParameterValue::Toggle(false));
  }

  #[test]
  fn a_number_is_limited_to_its_range() {
    let parameters = PatchParameters::new([CUTOFF]);

    parameters.set(0, ParameterValue::Number(5000.0));

    assert_eq!(parameters.number(0), 1000.0);
  }

  #[test]
  fn a_choice_takes_the_index_of_one_of_its_options() {
    let parameters = PatchParameters::new([ParameterKind::Choice { default: 1, options: &["Low", "High"] }]);

    assert_eq!(parameters.value(0), ParameterValue::Choice { choice: 1 });
    assert!(parameters.set(0, ParameterValue::Choice { choice: 0 }));
    assert!(!parameters.set(0, ParameterValue::Choice { choice: 2 }));
    assert!(!parameters.set(0, ParameterValue::Number(1.0)));

    assert_eq!(parameters.choice(0), 0);
  }

  #[test]
  fn a_value_that_does_not_fit_changes_nothing() {
    let parameters = PatchParameters::new([CUTOFF]);

    assert!(!parameters.set(0, ParameterValue::Toggle(true)));
    assert!(!parameters.set(0, ParameterValue::Number(f32::NAN)));
    assert!(!parameters.set(1, ParameterValue::Number(1.0)));

    assert_eq!(parameters.number(0), 500.0);
  }
}
