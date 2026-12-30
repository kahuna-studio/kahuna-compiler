use kahuna_core::midi::MidiEvent;
use kahuna_core::ModuleEnv;
use kahuna_unit::kahuna_converter;

/// How many different notes there are, so the list of the held ones never grows.
const NOTES: usize = 128;

#[kahuna_converter(id = "to-gate")]
pub struct MidiEventToGateParameter {
    active_notes: Vec<u8>,

    #[input]
    midi_events: Midi,

    #[output]
    out: Parameter<bool>,
}

impl MidiEventToGateParameter {
    pub fn init(_module_env: &ModuleEnv) -> Self {
        Self {
            active_notes: Vec::with_capacity(NOTES),
        }
    }

    pub fn reset(&mut self, _module_env: &ModuleEnv) {
        self.active_notes.clear();
    }

    pub fn process(&mut self, midi_events: &[MidiEvent], out: &mut bool) {
        for event in midi_events {
            match event {
                MidiEvent::NoteOn { note, velocity } if *velocity > 0 => {
                    if !self.active_notes.contains(note) {
                        self.active_notes.push(*note);
                    }
                }
                MidiEvent::NoteOn { note, .. } | MidiEvent::NoteOff { note, .. } => {
                    self.active_notes.retain(|n| n != note);
                }
            }
        }

        *out = !self.active_notes.is_empty();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kahuna_core::KahunaConverter;

    fn make() -> (MidiEventToGateParameter, bool) {
        (MidiEventToGateParameter::new(&ModuleEnv { sample_rate: 48000, max_buffer_size: 256 }), false)
    }

    fn note_on(note: u8) -> MidiEvent {
        MidiEvent::NoteOn { note, velocity: 100 }
    }

    fn note_off(note: u8) -> MidiEvent {
        MidiEvent::NoteOff { note }
    }

    fn note_on_vel0(note: u8) -> MidiEvent {
        MidiEvent::NoteOn { note, velocity: 0 }
    }

    #[test]
    fn no_events_yields_false() {
        let (mut m, mut out) = make();
        m.process(&[], &mut out);
        assert_eq!(out, false);
    }

    #[test]
    fn note_on_yields_true() {
        let (mut m, mut out) = make();
        m.process(&[note_on(60)], &mut out);
        assert_eq!(out, true);
    }

    #[test]
    fn note_off_yields_false_when_no_notes_remain() {
        let (mut m, mut out) = make();
        m.process(&[note_on(60)], &mut out);
        m.process(&[note_off(60)], &mut out);
        assert_eq!(out, false);
    }

    #[test]
    fn note_on_velocity_0_yields_false_when_no_notes_remain() {
        let (mut m, mut out) = make();
        m.process(&[note_on(60)], &mut out);
        m.process(&[note_on_vel0(60)], &mut out);
        assert_eq!(out, false);
    }

    #[test]
    fn gate_stays_open_while_multiple_notes_held() {
        let (mut m, mut out) = make();
        m.process(&[note_on(60), note_on(64)], &mut out);
        m.process(&[note_off(60)], &mut out);
        assert_eq!(out, true);
        m.process(&[note_off(64)], &mut out);
        assert_eq!(out, false);
    }

    #[test]
    fn spurious_note_off_does_not_underflow() {
        let (mut m, mut out) = make();
        m.process(&[note_off(60), note_off(64)], &mut out);
        assert_eq!(out, false);
        assert!(m.active_notes.is_empty());
    }

    #[test]
    fn duplicate_note_on_does_not_stack() {
        let (mut m, mut out) = make();
        m.process(&[note_on(60), note_on(60)], &mut out);
        m.process(&[note_off(60)], &mut out);
        assert_eq!(out, false);
        assert!(m.active_notes.is_empty());
    }
}
