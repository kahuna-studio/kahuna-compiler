use kahuna_core::midi::MidiEvent;
use kahuna_core::ModuleEnv;
use kahuna_unit::kahuna_region;

/// The voices of a MIDI instrument: every note goes to the first free lane, and its note off to the
/// lane that plays it. Notes that find no free lane are dropped.
#[kahuna_region(id = "poly")]
pub struct Poly {
    assignments: Vec<Option<u8>>,

    #[input]
    midi_events: Midi,

    #[output]
    out: Midi,
}

impl Poly {
    pub fn init(_module_env: &ModuleEnv, lanes: usize) -> Self {
        Self {
            assignments: vec![None; lanes],
        }
    }

    pub fn reset(&mut self, _module_env: &ModuleEnv, _lanes: usize) {
        self.assignments.fill(None);
    }

    pub fn process(&mut self, midi_events: &[MidiEvent], out: &mut [Vec<MidiEvent>]) {
        for lane_events in out.iter_mut() {
            lane_events.clear();
        }

        for event in midi_events {
            match event {
                MidiEvent::NoteOn { note, velocity } if *velocity > 0 => {
                    if let Some(lane) = self.assignments.iter().position(|assigned| assigned.is_none()) {
                        self.assignments[lane] = Some(*note);
                        out[lane].push(event.clone());
                    }
                }
                MidiEvent::NoteOff { note } | MidiEvent::NoteOn { note, velocity: 0 } => {
                    if let Some(lane) = self.assignments.iter().position(|assigned| *assigned == Some(*note)) {
                        out[lane].push(event.clone());
                        self.assignments[lane] = None;
                    }
                }
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn poly(lanes: usize) -> (Poly, Vec<Vec<MidiEvent>>) {
        let env = ModuleEnv { sample_rate: 48_000, max_buffer_size: 64 };
        (Poly::init(&env, lanes), vec![Vec::new(); lanes])
    }

    fn note_on(note: u8) -> MidiEvent {
        MidiEvent::NoteOn { note, velocity: 100 }
    }

    #[test]
    fn notes_go_to_the_first_free_lane() {
        let (mut poly, mut out) = poly(2);

        poly.process(&[note_on(60), note_on(64)], &mut out);

        assert_eq!(shown(&out), "[[NoteOn { note: 60, velocity: 100 }], [NoteOn { note: 64, velocity: 100 }]]");
    }

    #[test]
    fn a_note_off_goes_to_the_lane_of_its_note_and_frees_it() {
        let (mut poly, mut out) = poly(2);
        poly.process(&[note_on(60), note_on(64)], &mut out);

        poly.process(&[MidiEvent::NoteOff { note: 60 }, note_on(67)], &mut out);

        assert_eq!(shown(&out), "[[NoteOff { note: 60 }, NoteOn { note: 67, velocity: 100 }], []]");
    }

    #[test]
    fn notes_without_a_free_lane_are_dropped() {
        let (mut poly, mut out) = poly(1);

        poly.process(&[note_on(60), note_on(64)], &mut out);

        assert_eq!(shown(&out), "[[NoteOn { note: 60, velocity: 100 }]]");
    }

    /// `MidiEvent` is not `PartialEq`, so the lanes are compared as text.
    fn shown(lanes: &[Vec<MidiEvent>]) -> String {
        format!("{lanes:?}")
    }
}
