use kahuna_core::midi::MidiEvent;
use kahuna_core::{ModuleEnv, Unipolar};
use kahuna_unit::kahuna_converter;

/// How many different notes there are, so the list of the held ones never grows.
const NOTES: usize = 128;

/// Turns MIDI events into the velocity (strike strength) of the most recently pressed note, scaled to 0.0..=1.0.
///
/// After the last key is released the value is held, so a release phase still follows the strength of the last note.
#[kahuna_converter(id = "to-velocity")]
pub struct MidiEventToVelocityParameter {
    active_notes: Vec<(u8, u8)>,
    last_velocity: f32,

    #[input]
    midi_events: Midi,

    #[output]
    out: Parameter<Unipolar>,
}

impl MidiEventToVelocityParameter {
    pub fn init(_module_env: &ModuleEnv) -> Self {
        Self {
            active_notes: Vec::with_capacity(NOTES),
            last_velocity: 0.0,
        }
    }

    pub fn reset(&mut self, _module_env: &ModuleEnv) {
        self.active_notes.clear();
        self.last_velocity = 0.0;
    }

    pub fn process(&mut self, midi_events: &[MidiEvent], out: &mut f32) {
        for event in midi_events {
            match event {
                MidiEvent::NoteOn { note, velocity } if *velocity > 0 => {
                    self.active_notes.retain(|(n, _)| n != note);
                    self.active_notes.push((*note, *velocity));
                }
                MidiEvent::NoteOn { note, .. } | MidiEvent::NoteOff { note, .. } => {
                    self.active_notes.retain(|(n, _)| n != note);
                }
            }
        }

        if let Some(&(_, velocity)) = self.active_notes.last() {
            self.last_velocity = velocity_to_unit(velocity);
        }
        *out = self.last_velocity;
    }
}

#[inline]
fn velocity_to_unit(velocity: u8) -> f32 {
    velocity as f32 / 127.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use kahuna_core::KahunaConverter;

    fn make() -> (MidiEventToVelocityParameter, f32) {
        (MidiEventToVelocityParameter::new(&ModuleEnv { sample_rate: 48000, max_buffer_size: 256 }), 0.0)
    }

    fn note_on(note: u8, velocity: u8) -> MidiEvent {
        MidiEvent::NoteOn { note, velocity }
    }

    fn note_off(note: u8) -> MidiEvent {
        MidiEvent::NoteOff { note }
    }

    #[test]
    fn no_events_yields_zero() {
        let (mut m, mut out) = make();
        m.process(&[], &mut out);
        assert_eq!(out, 0.0);
    }

    #[test]
    fn note_on_yields_the_velocity_scaled_to_the_unit_range() {
        let (mut m, mut out) = make();
        m.process(&[note_on(60, 127)], &mut out);
        assert_eq!(out, 1.0);
        m.process(&[note_on(62, 64)], &mut out);
        assert!((out - 64.0 / 127.0).abs() < 1e-6);
    }

    #[test]
    fn note_off_holds_the_last_velocity() {
        let (mut m, mut out) = make();
        m.process(&[note_on(60, 100)], &mut out);
        let held = out;
        m.process(&[note_off(60)], &mut out);
        assert_eq!(out, held);
    }

    #[test]
    fn note_on_with_velocity_zero_counts_as_note_off() {
        let (mut m, mut out) = make();
        m.process(&[note_on(60, 100)], &mut out);
        let held = out;
        m.process(&[note_on(60, 0)], &mut out);
        assert_eq!(out, held);
        assert!(m.active_notes.is_empty());
    }

    #[test]
    fn last_pressed_note_wins() {
        let (mut m, mut out) = make();
        m.process(&[note_on(60, 30), note_on(64, 90)], &mut out);
        assert!((out - 90.0 / 127.0).abs() < 1e-6);
    }

    #[test]
    fn releasing_the_top_note_falls_back_to_the_previous_velocity() {
        let (mut m, mut out) = make();
        m.process(&[note_on(60, 30), note_on(64, 90)], &mut out);
        m.process(&[note_off(64)], &mut out);
        assert!((out - 30.0 / 127.0).abs() < 1e-6);
    }

    #[test]
    fn repeated_note_on_replaces_the_velocity_without_stacking() {
        let (mut m, mut out) = make();
        m.process(&[note_on(60, 30), note_on(60, 100)], &mut out);
        assert!((out - 100.0 / 127.0).abs() < 1e-6);
        m.process(&[note_off(60)], &mut out);
        assert!(m.active_notes.is_empty());
    }
}
