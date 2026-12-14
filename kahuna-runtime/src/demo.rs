//! A few notes the standalone instrument plays on a key press, so that an instrument can be heard
//! without a MIDI keyboard.

use kahuna_core::midi::{MidiEvent, MidiQueue};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// An arpeggio of A minor with rising velocity, then a chord that is held for three seconds.
const ARPEGGIO: [(u8, u8); 4] = [(57, 70), (60, 85), (64, 100), (69, 115)];
const ARPEGGIO_STEP: Duration = Duration::from_millis(300);
const ARPEGGIO_NOTE_LENGTH: Duration = Duration::from_millis(500);
const CHORD: [u8; 4] = [45, 52, 60, 64];
const CHORD_VELOCITY: u8 = 100;
const CHORD_START: Duration = Duration::from_millis(1500);
const CHORD_LENGTH: Duration = Duration::from_millis(3000);

/// Plays the demo notes in the background, unless the previous demo is still playing. Returns whether
/// a demo was started.
pub fn play(queue: MidiQueue, playing: &Arc<AtomicBool>) -> bool {
  if playing
      .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
      .is_err()
  {
    return false;
  }

  let playing = Arc::clone(playing);

  std::thread::spawn(move || {
    while playing.load(Ordering::Acquire) {
      let start = Instant::now();

      for (at, event) in events() {
        if !playing.load(Ordering::Acquire) {
          break;
        }

        std::thread::sleep(
          (start + at).saturating_duration_since(Instant::now()),
        );

        queue.lock().unwrap().push(event);
      }
    }

    playing.store(false, Ordering::Release);
  });

  true
}

/// The demo events with the time since the start at which each one happens, in chronological order.
fn events() -> Vec<(Duration, MidiEvent)> {
  let mut events = Vec::new();
  for (index, (note, velocity)) in ARPEGGIO.into_iter().enumerate() {
    let start = ARPEGGIO_STEP * index as u32;
    events.push((start, MidiEvent::NoteOn { note, velocity }));
    events.push((start + ARPEGGIO_NOTE_LENGTH, MidiEvent::NoteOff { note }));
  }
  for note in CHORD {
    events.push((CHORD_START, MidiEvent::NoteOn { note, velocity: CHORD_VELOCITY }));
    events.push((CHORD_START + CHORD_LENGTH, MidiEvent::NoteOff { note }));
  }
  events.sort_by_key(|(at, _)| *at);
  events
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn the_events_are_in_chronological_order() {
    let times: Vec<Duration> = events().into_iter().map(|(at, _)| at).collect();

    assert!(times.windows(2).all(|pair| pair[0] <= pair[1]), "{times:?}");
  }

  #[test]
  fn every_note_alternates_between_starting_and_ending() {
    let events = events();
    let notes: std::collections::BTreeSet<u8> = events
      .iter()
      .map(|(_, event)| match event {
        MidiEvent::NoteOn { note, .. } | MidiEvent::NoteOff { note } => *note,
      })
      .collect();
    for note in notes {
      let mut sounding = false;
      for (_, event) in &events {
        match event {
          MidiEvent::NoteOn { note: n, .. } if *n == note => {
            assert!(!sounding, "note {note} starts twice");
            sounding = true;
          }
          MidiEvent::NoteOff { note: n } if *n == note => {
            assert!(sounding, "note {note} ends without starting");
            sounding = false;
          }
          _ => {}
        }
      }
      assert!(!sounding, "note {note} never ends");
    }
  }

  #[test]
  fn the_arpeggio_has_ended_when_the_chord_starts() {
    let last_arpeggio_end = ARPEGGIO_STEP * (ARPEGGIO.len() as u32 - 1) + ARPEGGIO_NOTE_LENGTH;

    assert!(last_arpeggio_end <= CHORD_START);
  }

  #[test]
  fn the_demo_uses_different_velocities() {
    let velocities: Vec<u8> = events()
      .into_iter()
      .filter_map(|(_, event)| match event {
        MidiEvent::NoteOn { velocity, .. } => Some(velocity),
        _ => None,
      })
      .collect();

    assert!(velocities.iter().any(|v| *v != velocities[0]));
  }

  #[test]
  fn a_second_demo_does_not_start_while_the_first_is_playing() {
    let queue: MidiQueue = Arc::new(std::sync::Mutex::new(Vec::new()));
    let playing = Arc::new(AtomicBool::new(true));

    assert!(!play(queue.clone(), &playing));
    assert!(queue.lock().unwrap().is_empty());
  }
}
