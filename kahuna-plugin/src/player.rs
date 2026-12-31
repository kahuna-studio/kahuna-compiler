//! Plays a patch block by block, without knowing anything about the plugin formats.

use crate::host_io::HostIo;
use kahuna_core::io_nodes::IoNodeFactory;
use kahuna_core::midi::MidiEvent;
use kahuna_core::parameters::PatchParameters;
use kahuna_core::patch::KahunaPatch;

pub(crate) struct Player<P: KahunaPatch> {
  patch: P,
  parameters: PatchParameters,
  io: HostIo,
  max_buffer_size: usize,
}

/// An event of the host and the frame of the current block it happens at.
#[derive(Debug, Clone)]
pub(crate) struct TimedEvent {
  pub frame: usize,
  pub event: PlayerEvent,
}

#[derive(Debug, Clone)]
pub(crate) enum PlayerEvent {
  Midi(MidiEvent),
  /// Ends every note.
  ReleaseAll,
}

impl<P: KahunaPatch> Player<P> {
  pub fn new(max_buffer_size: usize, build_patch: impl FnOnce(&dyn IoNodeFactory) -> (P, PatchParameters)) -> Self {
    let io = HostIo::new(max_buffer_size);
    let (patch, parameters) = build_patch(&io);
    Self { patch, parameters, io, max_buffer_size }
  }

  /// Forgets everything that has happened so far.
  pub fn reset(&mut self) {
    self.io.clear();
    self.patch.reset();
  }

  /// Renders one block of the host in place: `left` and `right` hold the audio input and receive the
  /// output. A patch reads its events once per call, so the block is split at every event, which
  /// makes notes start on their frame.
  ///
  /// `next_event` returns the events in the order of their frames, `send` gets those of the patch.
  /// Both work on the same `host`. `set_parameters` brings the parameters of the patch up to date; it is
  /// called before every chunk.
  pub fn render<H>(
    &mut self,
    left: &mut [f32],
    right: &mut [f32],
    host: &mut H,
    mut set_parameters: impl FnMut(&PatchParameters),
    mut next_event: impl FnMut(&mut H) -> Option<TimedEvent>,
    mut send: impl FnMut(&mut H, usize, MidiEvent),
  ) {
    let frames = left.len().min(right.len());
    let mut pending = next_event(host);
    let mut start = 0;
    while start < frames {
      while let Some(due) = pending.take_if(|timed| timed.frame <= start) {
        self.io.receive(due.event);
        pending = next_event(host);
      }
      let next_event_frame = pending.as_ref().map_or(frames, |timed| timed.frame);
      let end = next_event_frame.min(frames).min(start + self.max_buffer_size);
      set_parameters(&self.parameters);
      self.render_chunk(&mut left[start..end], &mut right[start..end]);
      self.io.drain_sent(|event| send(host, start, event));
      start = end;
    }
    // Events behind the end of the block are not lost: the next block starts with them.
    while let Some(late) = pending {
      self.io.receive(late.event);
      pending = next_event(host);
    }
  }

  fn render_chunk(&mut self, left: &mut [f32], right: &mut [f32]) {
    self.io.load_input(left, right);
    self.patch.process(left.len());
    self.io.store_output(left, right);
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use kahuna_core::io_nodes::{AudioInputNode, AudioOutputNode, MidiInputNode, MidiOutputNode};
  use kahuna_core::parameters::{ParameterKind, ParameterValue};

  /// Passes its input on with half the volume, repeats its notes and records every call.
  struct RecordingPatch {
    midi_in: Box<dyn MidiInputNode>,
    midi_out: Box<dyn MidiOutputNode>,
    audio_in: Box<dyn AudioInputNode>,
    audio_out: Box<dyn AudioOutputNode>,
    calls: Vec<(usize, usize)>,
    resets: usize,
  }

  impl KahunaPatch for RecordingPatch {
    fn process(&mut self, frames: usize) {
      let mut events = Vec::new();
      self.midi_in.process(&mut events);
      self.midi_out.process(&events);
      self.calls.push((frames, events.len()));
      let (mut left, mut right) = (vec![0.0; frames], vec![0.0; frames]);
      self.audio_in.process(&mut left, &mut right);
      left.iter_mut().chain(right.iter_mut()).for_each(|sample| *sample *= 0.5);
      self.audio_out.process(&left, &right);
    }

    fn reset(&mut self) {
      self.resets += 1;
    }
  }

  fn player(max_buffer_size: usize) -> Player<RecordingPatch> {
    Player::new(max_buffer_size, |factory| {
      let parameters = PatchParameters::new([ParameterKind::Toggle { default: false }]);
      let patch = RecordingPatch {
        midi_in: factory.create_midi_in(),
        midi_out: factory.create_midi_out(),
        audio_in: factory.create_audio_in(),
        audio_out: factory.create_audio_out(),
        calls: Vec::new(),
        resets: 0,
      };
      (patch, parameters)
    })
  }

  fn note_on(frame: usize) -> TimedEvent {
    TimedEvent { frame, event: PlayerEvent::Midi(MidiEvent::NoteOn { note: 60, velocity: 100 }) }
  }

  /// Renders a block of ones and returns the frames of the events the patch has sent.
  fn render(player: &mut Player<RecordingPatch>, frames: usize, events: Vec<TimedEvent>) -> Vec<usize> {
    let (mut left, mut right) = (vec![1.0; frames], vec![1.0; frames]);
    let mut host = (events.into_iter(), Vec::new());
    player.render(
      &mut left,
      &mut right,
      &mut host,
      |_| {},
      |host| host.0.next(),
      |host, frame, _| host.1.push(frame),
    );
    assert!(left.iter().chain(&right).all(|sample| *sample == 0.5));
    host.1
  }

  #[test]
  fn a_block_is_split_at_its_events() {
    let mut player = player(512);

    let sent = render(&mut player, 100, vec![note_on(0), note_on(30), note_on(30), note_on(70)]);

    assert_eq!(player.patch.calls, [(30, 1), (40, 2), (30, 1)]);
    assert_eq!(sent, [0, 30, 30, 70]);
  }

  #[test]
  fn a_long_block_is_split_into_chunks_the_patch_is_built_for() {
    let mut player = player(64);

    render(&mut player, 150, Vec::new());

    assert_eq!(player.patch.calls, [(64, 0), (64, 0), (22, 0)]);
  }

  #[test]
  fn the_parameters_are_set_before_every_chunk() {
    let mut player = player(64);
    let (mut left, mut right) = (vec![1.0; 100], vec![1.0; 100]);
    let mut chunks = 0;

    player.render(
      &mut left,
      &mut right,
      &mut (),
      |parameters| {
        chunks += 1;
        parameters.set(0, ParameterValue::Toggle(true));
      },
      |_| None,
      |_, _, _| {},
    );

    assert_eq!(chunks, 2);
    assert!(player.parameters.toggle(0));
  }

  #[test]
  fn an_event_behind_the_block_reaches_the_next_one() {
    let mut player = player(512);

    render(&mut player, 10, vec![note_on(10)]);
    render(&mut player, 10, Vec::new());

    assert_eq!(player.patch.calls, [(10, 0), (10, 1)]);
  }

  #[test]
  fn a_reset_reaches_the_patch_and_drops_events_that_wait_for_it() {
    let mut player = player(512);
    render(&mut player, 10, vec![note_on(10)]);

    player.reset();
    // The patch got the waiting event into its input, but has not read it yet.
    render(&mut player, 10, Vec::new());

    assert_eq!(player.patch.resets, 1);
    assert_eq!(player.patch.calls, [(10, 0), (10, 0)]);
  }

  #[test]
  fn releasing_all_notes_ends_every_key() {
    let mut player = player(512);

    render(&mut player, 10, vec![TimedEvent { frame: 0, event: PlayerEvent::ReleaseAll }]);

    assert_eq!(player.patch.calls, [(10, 128)]);
  }
}
