//! What passes the devices of a running instrument, for level meters and activity lights.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;

/// What passed the devices since the previous reading.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct IoActivity {
  /// Peak level over all channels, 1.0 is full scale; values from 1.0 on clip.
  pub audio_in: f32,
  pub audio_out: f32,
  /// Whether a note event was received or sent.
  pub midi_in: bool,
  pub midi_out: bool,
}

/// Collects the activity of the devices. Clones share it. Recording does not block or allocate, so it
/// is safe on the audio thread.
#[derive(Debug, Clone, Default)]
pub struct IoMeter {
  state: Arc<State>,
}

/// The peaks are the bits of non-negative `f32`s, which are ordered like the numbers.
#[derive(Debug, Default)]
struct State {
  audio_in: AtomicU32,
  audio_out: AtomicU32,
  midi_in: AtomicBool,
  midi_out: AtomicBool,
}

impl IoMeter {
  /// The activity since the previous call.
  pub fn take(&self) -> IoActivity {
    IoActivity {
      audio_in: f32::from_bits(self.state.audio_in.swap(0, Ordering::Relaxed)),
      audio_out: f32::from_bits(self.state.audio_out.swap(0, Ordering::Relaxed)),
      midi_in: self.state.midi_in.swap(false, Ordering::Relaxed),
      midi_out: self.state.midi_out.swap(false, Ordering::Relaxed),
    }
  }

  pub(crate) fn record_audio_in(&self, samples: &[f32]) {
    self.state.audio_in.fetch_max(peak(samples).to_bits(), Ordering::Relaxed);
  }

  pub(crate) fn record_audio_out(&self, samples: &[f32]) {
    self.state.audio_out.fetch_max(peak(samples).to_bits(), Ordering::Relaxed);
  }

  pub(crate) fn record_midi_in(&self) {
    self.state.midi_in.store(true, Ordering::Relaxed);
  }

  pub(crate) fn record_midi_out(&self) {
    self.state.midi_out.store(true, Ordering::Relaxed);
  }
}

/// The largest magnitude, finite also for a signal that is not. `NaN` samples are ignored.
fn peak(samples: &[f32]) -> f32 {
  samples.iter().map(|sample| sample.abs()).fold(0.0, f32::max).min(f32::MAX)
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn a_reading_holds_the_peaks_and_events_since_the_previous_one() {
    let meter = IoMeter::default();
    meter.record_audio_out(&[0.2, -0.8]);
    meter.record_audio_out(&[0.5]);
    meter.record_audio_in(&[0.25]);
    meter.clone().record_midi_in();

    assert_eq!(meter.take(), IoActivity { audio_in: 0.25, audio_out: 0.8, midi_in: true, midi_out: false });
    assert_eq!(meter.take(), IoActivity::default());
  }

  #[test]
  fn a_broken_signal_gives_a_finite_level() {
    assert_eq!(peak(&[f32::NAN, 0.5]), 0.5);
    assert_eq!(peak(&[f32::NEG_INFINITY]), f32::MAX);
  }
}
