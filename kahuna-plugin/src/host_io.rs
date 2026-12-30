//! The IO nodes of a patch inside a plugin. They read and write buffers that the [`Player`] fills from
//! and empties into the buffers of the host. The buffers have their capacity from the start, so the
//! audio thread does not allocate for them.
//!
//! [`Player`]: crate::player::Player

use crate::player::PlayerEvent;
use kahuna_core::io_nodes::{AudioInputNode, AudioOutputNode, IoNodeFactory, MidiInputNode, MidiOutputNode};
use kahuna_core::midi::MidiEvent;
use kahuna_core::patch::EVENT_CAPACITY;
use std::sync::{Arc, Mutex};

/// Creates the nodes and is the other end of them. Everything runs on the audio thread, so the locks,
/// which the node traits require by being `Send`, are never contended.
pub(crate) struct HostIo {
  received: Events,
  sent: Events,
  input: Stereo,
  output: Stereo,
}

type Events = Arc<Mutex<Vec<MidiEvent>>>;
type Stereo = Arc<Mutex<[Vec<f32>; 2]>>;

impl HostIo {
  pub fn new(max_buffer_size: usize) -> Self {
    let events = || Arc::new(Mutex::new(Vec::with_capacity(EVENT_CAPACITY)));
    let stereo = || Arc::new(Mutex::new([0, 1].map(|_| Vec::with_capacity(max_buffer_size))));
    Self { received: events(), sent: events(), input: stereo(), output: stereo() }
  }

  /// Hands an event to the MIDI input of the patch.
  pub fn receive(&self, event: PlayerEvent) {
    let mut received = self.received.lock().unwrap();
    match event {
      PlayerEvent::Midi(event) => received.push(event),
      PlayerEvent::ReleaseAll => received.extend((0..128).map(|note| MidiEvent::NoteOff { note })),
    }
  }

  /// Forgets the events that have not been passed on yet.
  pub fn clear(&self) {
    self.received.lock().unwrap().clear();
    self.sent.lock().unwrap().clear();
  }

  /// Takes what the MIDI output of the patch has sent.
  pub fn drain_sent(&self, send: impl FnMut(MidiEvent)) {
    self.sent.lock().unwrap().drain(..).for_each(send);
  }

  pub fn load_input(&self, left: &[f32], right: &[f32]) {
    let mut input = self.input.lock().unwrap();
    fill(&mut input[0], left);
    fill(&mut input[1], right);
    // A patch without an audio output must be silent, not repeat its last block.
    self.output.lock().unwrap().iter_mut().for_each(Vec::clear);
  }

  pub fn store_output(&self, left: &mut [f32], right: &mut [f32]) {
    let output = self.output.lock().unwrap();
    copy_or_silence(&output[0], left);
    copy_or_silence(&output[1], right);
  }
}

impl IoNodeFactory for HostIo {
  fn create_midi_in(&self) -> Box<dyn MidiInputNode> {
    Box::new(MidiIn(self.received.clone()))
  }

  fn create_midi_out(&self) -> Box<dyn MidiOutputNode> {
    Box::new(MidiOut(self.sent.clone()))
  }

  fn create_audio_in(&self) -> Box<dyn AudioInputNode> {
    Box::new(AudioIn(self.input.clone()))
  }

  fn create_audio_out(&self) -> Box<dyn AudioOutputNode> {
    Box::new(AudioOut(self.output.clone()))
  }
}

struct MidiIn(Events);

impl MidiInputNode for MidiIn {
  fn process(&mut self, out: &mut Vec<MidiEvent>) {
    out.clear();
    out.append(&mut self.0.lock().unwrap());
  }
}

struct MidiOut(Events);

impl MidiOutputNode for MidiOut {
  fn process(&mut self, events: &[MidiEvent]) {
    self.0.lock().unwrap().extend_from_slice(events);
  }
}

struct AudioIn(Stereo);

impl AudioInputNode for AudioIn {
  fn process(&mut self, left: &mut [f32], right: &mut [f32]) {
    let input = self.0.lock().unwrap();
    copy_or_silence(&input[0], left);
    copy_or_silence(&input[1], right);
  }
}

struct AudioOut(Stereo);

impl AudioOutputNode for AudioOut {
  fn process(&mut self, left: &[f32], right: &[f32]) {
    let mut output = self.0.lock().unwrap();
    fill(&mut output[0], left);
    fill(&mut output[1], right);
  }
}

fn fill(buffer: &mut Vec<f32>, samples: &[f32]) {
  buffer.clear();
  buffer.extend_from_slice(samples);
}

/// Copies as far as both reach, the rest of `target` is silent.
fn copy_or_silence(source: &[f32], target: &mut [f32]) {
  let available = source.len().min(target.len());
  target[..available].copy_from_slice(&source[..available]);
  target[available..].fill(0.0);
}
