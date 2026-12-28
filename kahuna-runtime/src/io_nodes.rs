use crate::{audio, midi, IoMeter, MidiPort, RuntimeConfig};
use kahuna_core::io_nodes::{AudioInputNode, AudioOutputNode, IoNodeFactory, MidiInputNode, MidiOutputNode};
use kahuna_core::midi::{MidiEvent, MidiQueue};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex, OnceLock};

/// The IO nodes of a running instrument. A clone creates nodes on the same devices.
#[derive(Clone)]
pub struct CpalIoNodeFactory {
    midi_queue: MidiQueue,
    audio_buffer: AudioBuffer,
    config: RuntimeConfig,
    questions: Option<DeviceQuestions>,
    sample_rate: u32,
    max_buffer_size: usize,
    meter: IoMeter,
    chosen_audio_input: Arc<OnceLock<Option<String>>>,
    chosen_midi_output: Arc<OnceLock<Option<String>>>,
}

/// Asks for a device the configuration leaves open, when the first node needs it.
#[derive(Clone, Copy)]
pub(crate) struct DeviceQuestions {
    pub audio_input: fn() -> Option<String>,
    pub midi_output: fn() -> Option<String>,
}

impl CpalIoNodeFactory {
    pub(crate) fn new(
        midi_queue: MidiQueue,
        audio_buffer: AudioBuffer,
        config: RuntimeConfig,
        questions: Option<DeviceQuestions>,
        sample_rate: u32,
        max_buffer_size: usize,
        meter: IoMeter,
    ) -> Self {
        Self {
            midi_queue,
            audio_buffer,
            config,
            questions,
            sample_rate,
            max_buffer_size,
            meter,
            chosen_audio_input: Arc::default(),
            chosen_midi_output: Arc::default(),
        }
    }
}

impl IoNodeFactory for CpalIoNodeFactory {
    fn create_midi_in(&self) -> Box<dyn MidiInputNode> {
        Box::new(MidiIn::new(self.midi_queue.clone()))
    }

    /// Without a usable port the node sends nowhere, which is reported on stderr.
    fn create_midi_out(&self) -> Box<dyn MidiOutputNode> {
        if self.config.midi_output == MidiPort::Disabled {
            return Box::new(MidiOut::new(Box::new(|_| {})));
        }
        let requested = self.chosen_midi_output.get_or_init(|| match &self.config.midi_output {
            MidiPort::Named(name) => Some(name.clone()),
            _ => self.questions.and_then(|questions| (questions.midi_output)()),
        });
        let node = midi::open_output(requested.as_deref(), self.meter.clone()).unwrap_or_else(|error| {
            eprintln!("[MIDI] {error}. The MIDI output is not sent anywhere.");
            MidiOut::new(Box::new(|_| {}))
        });
        Box::new(node)
    }

    /// Without a usable device the node is silent, which is reported on stderr.
    fn create_audio_in(&self) -> Box<dyn AudioInputNode> {
        let requested = self.chosen_audio_input.get_or_init(|| {
            self.config.audio_input.clone().or_else(|| self.questions.and_then(|questions| (questions.audio_input)()))
        });
        let node = audio::open_input(requested.as_deref(), self.sample_rate, self.max_buffer_size, self.meter.clone()).unwrap_or_else(|error| {
            eprintln!("[Audio] {error}. The audio input is silent.");
            AudioIn::new(CapturedFrames::default(), None)
        });
        Box::new(node)
    }

    fn create_audio_out(&self) -> Box<dyn AudioOutputNode> {
        Box::new(AudioOut::new(self.audio_buffer.clone()))
    }
}

pub struct MidiIn {
    midi_queue: MidiQueue,
}

impl MidiIn {
    pub fn new(midi_queue: MidiQueue) -> Self {
        Self { midi_queue }
    }
}

impl MidiInputNode for MidiIn {
    fn process(&mut self, out: &mut Vec<MidiEvent>) {
        out.clear();
        out.extend(self.midi_queue.lock().unwrap().drain(..));
    }
}

#[derive(Default)]
pub struct AudioBufferData {
    pub left: Vec<f32>,
    pub right: Vec<f32>,
}

pub type AudioBuffer = Arc<Mutex<AudioBufferData>>;

pub struct AudioOut {
    buffer: AudioBuffer,
}

impl AudioOut {
    pub fn new(buffer: AudioBuffer) -> Self {
        Self { buffer }
    }
}

impl AudioOutputNode for AudioOut {
    fn process(&mut self, left: &[f32], right: &[f32]) {
        let mut buf = self.buffer.lock().unwrap();
        buf.left.clear();
        buf.left.extend_from_slice(left);
        buf.right.clear();
        buf.right.extend_from_slice(right);
    }
}

/// The stereo frames an input device has delivered and the patch has not read yet.
pub type CapturedFrames = Arc<Mutex<VecDeque<[f32; 2]>>>;

pub struct AudioIn {
    captured: CapturedFrames,
    _stream: Option<cpal::Stream>,
}

impl AudioIn {
    pub(crate) fn new(captured: CapturedFrames, stream: Option<cpal::Stream>) -> Self {
        Self { captured, _stream: stream }
    }
}

impl AudioInputNode for AudioIn {
    /// Silent until a whole block has arrived, which gives the input the lead it needs over the output.
    fn process(&mut self, left: &mut [f32], right: &mut [f32]) {
        let mut captured = self.captured.lock().unwrap();
        if captured.len() < left.len() {
            left.fill(0.0);
            right.fill(0.0);
            return;
        }
        let frames = left.len();
        for ((left, right), frame) in left.iter_mut().zip(right.iter_mut()).zip(captured.drain(..frames)) {
            [*left, *right] = frame;
        }
    }
}

/// Sends note events to a MIDI port and remembers which notes sound, so that none is left hanging.
pub struct MidiOut {
    send: Box<dyn FnMut(&[u8]) + Send>,
    sounding: [bool; 128],
}

impl MidiOut {
    pub(crate) fn new(send: Box<dyn FnMut(&[u8]) + Send>) -> Self {
        Self { send, sounding: [false; 128] }
    }

    fn send_event(&mut self, event: &MidiEvent) {
        let (note, sounds) = match *event {
            MidiEvent::NoteOn { note, velocity } => (note, velocity > 0),
            MidiEvent::NoteOff { note } => (note, false),
        };
        self.sounding[usize::from(note & 0x7F)] = sounds;
        (self.send)(&midi::midi_message(event));
    }
}

impl MidiOutputNode for MidiOut {
    fn process(&mut self, events: &[MidiEvent]) {
        for event in events {
            self.send_event(event);
        }
    }

    fn release(&mut self) {
        for note in 0..128u8 {
            if self.sounding[usize::from(note)] {
                self.send_event(&MidiEvent::NoteOff { note });
            }
        }
    }
}

impl Drop for MidiOut {
    fn drop(&mut self) {
        self.release();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dropped_midi_output_ends_the_notes_that_still_sound() {
        let sent = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&sent);
        let mut output = MidiOut::new(Box::new(move |message: &[u8]| log.lock().unwrap().push(message.to_vec())));
        output.process(&[
            MidiEvent::NoteOn { note: 60, velocity: 100 },
            MidiEvent::NoteOn { note: 64, velocity: 100 },
            MidiEvent::NoteOff { note: 60 },
        ]);
        sent.lock().unwrap().clear();

        drop(output);

        assert_eq!(*sent.lock().unwrap(), [vec![0x80, 64, 0]]);
    }

    #[test]
    fn audio_input_waits_for_a_whole_block() {
        let captured = CapturedFrames::default();
        captured.lock().unwrap().push_back([0.1, 0.2]);
        let mut input = AudioIn::new(Arc::clone(&captured), None);
        let (mut left, mut right) = ([1.0; 2], [1.0; 2]);

        input.process(&mut left, &mut right);
        assert_eq!((left, right), ([0.0; 2], [0.0; 2]));

        captured.lock().unwrap().push_back([0.3, 0.4]);
        input.process(&mut left, &mut right);
        assert_eq!((left, right), ([0.1, 0.3], [0.2, 0.4]));
    }
}
