//! The `nice-plug` side: describes the instrument to the host and passes audio and notes between the
//! host and the [`Player`].

use crate::Instrument;
use crate::parameters::PluginParameters;
use crate::player::{Player, PlayerEvent, TimedEvent};
use kahuna_core::midi::MidiEvent;
use nice_plug::midi::{Channel, Key, VoiceID};
use nice_plug::prelude::*;
use std::marker::PhantomData;
use std::num::NonZeroU32;
use std::sync::Arc;

/// The longest block the patch is built for. Longer host blocks are split.
const MAX_BUFFER_SIZE: usize = 2048;

pub struct KahunaPlugin<I: Instrument> {
  params: Arc<PluginParameters>,
  /// Built when the host activates the plugin, which is when the sample rate is known.
  player: Option<Player<I::Patch>>,
  instrument: PhantomData<I>,
}

impl<I: Instrument> Default for KahunaPlugin<I> {
  fn default() -> Self {
    Self { params: Arc::new(PluginParameters::new(I::PARAMETERS)), player: None, instrument: PhantomData }
  }
}

impl<I: Instrument> Plugin for KahunaPlugin<I> {
  const NAME: &'static str = I::NAME;
  const VENDOR: &'static str = I::CREATOR;
  const URL: &'static str = "";
  const EMAIL: &'static str = "";
  const VERSION: &'static str = I::VERSION;

  const AUDIO_IO_LAYOUTS: &'static [AudioIOLayout] = &[AudioIOLayout {
    main_input_channels: if I::AUDIO_INPUT { NonZeroU32::new(2) } else { None },
    main_output_channels: NonZeroU32::new(2),
    ..AudioIOLayout::const_default()
  }];

  const MIDI_INPUT: MidiConfig = if I::MIDI_INPUT { MidiConfig::Basic } else { MidiConfig::None };
  const MIDI_OUTPUT: MidiConfig = if I::MIDI_OUTPUT { MidiConfig::Basic } else { MidiConfig::None };

  type Editor = ();
  type SysExMessage = ();
  type BackgroundTask = ();

  fn params(&self) -> Arc<dyn Params> {
    self.params.clone()
  }

  fn activate(
    &mut self,
    _audio_io_layout: &AudioIOLayout,
    buffer_config: &BufferConfig,
    _context: &mut impl ActivateContext<Self>,
  ) -> bool {
    let sample_rate = buffer_config.sample_rate.round() as u32;
    let max_buffer_size = (buffer_config.max_buffer_size as usize).clamp(1, MAX_BUFFER_SIZE);
    self.player = Some(Player::new(max_buffer_size, |factory| {
      I::build_patch(sample_rate, max_buffer_size, factory)
    }));
    true
  }

  fn reset(&mut self) {
    if let Some(player) = self.player.as_mut() {
      player.reset();
    }
  }

  fn process(
    &mut self,
    buffer: &mut Buffer,
    _aux: &mut AuxiliaryBuffers,
    context: &mut impl ProcessContext<Self>,
  ) -> ProcessStatus {
    let (Some(player), [left, right]) = (self.player.as_mut(), buffer.as_slice()) else {
      return ProcessStatus::Normal;
    };
    let params = &self.params;
    player.render(
      left,
      right,
      context,
      |patch_parameters| params.write_to(patch_parameters),
      |context| std::iter::from_fn(|| context.next_event()).find_map(player_event),
      // A host without room for the event loses it, there is nothing to do about that here.
      |context, frame, event| _ = context.try_send_event(host_event(frame, event)),
    );
    // A patch can sound without any input, so the host must not stop calling it.
    ProcessStatus::KeepAlive
  }
}

impl<I: Instrument> ClapPlugin for KahunaPlugin<I> {
  const CLAP_ID: &'static str = I::ID;
  const CLAP_DESCRIPTION: Option<&'static str> = None;
  const CLAP_MANUAL_URL: Option<&'static str> = None;
  const CLAP_SUPPORT_URL: Option<&'static str> = None;
  const CLAP_FEATURES: &'static [ClapFeature] = if is_effect::<I>() {
    &[ClapFeature::AudioEffect, ClapFeature::Stereo]
  } else {
    &[ClapFeature::Instrument, ClapFeature::Synthesizer, ClapFeature::Stereo]
  };
}

impl<I: Instrument> Vst3Plugin for KahunaPlugin<I> {
  const VST3_CLASS_ID: [u8; 16] = class_id(I::ID);
  const VST3_SUBCATEGORIES: &'static [Vst3SubCategory] = if is_effect::<I>() {
    &[Vst3SubCategory::Fx, Vst3SubCategory::Stereo]
  } else {
    &[Vst3SubCategory::Instrument, Vst3SubCategory::Synth, Vst3SubCategory::Stereo]
  };
}

/// An instrument that processes audio and takes no notes is an effect.
const fn is_effect<I: Instrument>() -> bool {
  I::AUDIO_INPUT && !I::MIDI_INPUT
}

/// The 128 bit FNV-1a hash of the instrument id. Saved projects refer to a VST3 plugin by its class
/// id, so this function must keep giving the same result.
const fn class_id(instrument_id: &str) -> [u8; 16] {
  let bytes = instrument_id.as_bytes();
  let mut hash: u128 = 0x6c62272e07bb014262b821756295c58d;
  let mut index = 0;
  while index < bytes.len() {
    hash ^= bytes[index] as u128;
    hash = hash.wrapping_mul(0x0000000001000000000000000000013b);
    index += 1;
  }
  hash.to_be_bytes()
}

/// What a note event of the host means for the patch, or `None` if it means nothing to it.
fn player_event(event: NoteEvent<()>) -> Option<TimedEvent> {
  let (frame, event) = match event {
    NoteEvent::NoteOn { timing, key: Key::Number(note), velocity, .. } => {
      // Velocity 0 would turn the note on into a note off.
      let velocity = (velocity * 127.0).round().clamp(1.0, 127.0) as u8;
      (timing, PlayerEvent::Midi(MidiEvent::NoteOn { note, velocity }))
    }
    NoteEvent::NoteOff { timing, key, .. } | NoteEvent::Choke { timing, key, .. } => match key {
      Key::Number(note) => (timing, PlayerEvent::Midi(MidiEvent::NoteOff { note })),
      Key::Wildcard => (timing, PlayerEvent::ReleaseAll),
    },
    _ => return None,
  };
  Some(TimedEvent { frame: frame as usize, event })
}

fn host_event(frame: usize, event: MidiEvent) -> NoteEvent<()> {
  let timing = frame as u32;
  let voice_id = VoiceID::Wildcard;
  let channel = Channel::Number(0);
  match event {
    MidiEvent::NoteOn { note, velocity } => {
      NoteEvent::NoteOn { timing, voice_id, channel, key: Key::Number(note), velocity: f32::from(velocity) / 127.0 }
    }
    MidiEvent::NoteOff { note } => {
      NoteEvent::NoteOff { timing, voice_id, channel, key: Key::Number(note), velocity: 0.0 }
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn the_class_id_of_an_instrument_never_changes() {
    assert_eq!(class_id(""), 0x6c62272e07bb014262b821756295c58d_u128.to_be_bytes());
    assert_eq!(class_id("a"), 0xd228cb696f1a8caf78912b704e4a8964_u128.to_be_bytes());
    assert_ne!(class_id("jane-doe.my-synth"), class_id("jane-doe.my-synth-2"));
  }
}
