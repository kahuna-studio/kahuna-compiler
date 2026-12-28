//! Runs a compiled instrument on the audio and MIDI devices of the system.
//!
//! Two layers: `start` opens the devices and returns a `RunningInstrument` that plays until it is
//! dropped. `run_standalone` is what the generated `main.rs` of an instrument calls: it asks on the
//! command line which devices to use, plays until the user presses Enter and plays a few demo notes
//! on Space. A host such as the Studio can use `start` and the device lists directly.

mod audio;
mod demo;
mod error;
pub mod io_nodes;
mod meter;
pub mod midi;
mod selection;
mod standalone;
mod terminal;

pub use error::RuntimeError;
pub use meter::{IoActivity, IoMeter};

use crate::io_nodes::{AudioBuffer, AudioBufferData, CpalIoNodeFactory, DeviceQuestions};
use cpal::traits::{DeviceTrait, StreamTrait};
use kahuna_core::midi::MidiQueue;
use kahuna_core::patch::KahunaPatch;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

/// Which devices an instrument runs on. For audio `None` is the system default, a name selects the
/// device with exactly that name (see the `list_` functions). The audio input and the MIDI
/// output are opened only if the patch has the interface for them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RuntimeConfig {
  pub audio_output: Option<String>,
  pub midi_input: MidiPort,
  pub audio_input: Option<String>,
  pub midi_output: MidiPort,
}

/// Which MIDI port an instrument uses in one direction.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum MidiPort {
  /// The first port of the system.
  #[default]
  First,
  /// The port with exactly this name.
  Named(String),
  /// No port: nothing is received, or nothing is sent.
  Disabled,
}

/// An instrument that is playing. Audio and MIDI stop when it is dropped.
pub struct RunningInstrument {
  _stream: cpal::Stream,
  _midi_connection: Option<midir::MidiInputConnection<()>>,
  midi_queue: MidiQueue,
  demo_playing: Arc<AtomicBool>,
  meter: IoMeter,
}

impl RunningInstrument {
  /// The levels and MIDI activity of the devices, which can be read from any thread. The audio input
  /// and the MIDI output report only while the patch uses them; demo notes are not MIDI input.
  pub fn io_meter(&self) -> IoMeter {
    self.meter.clone()
  }

  /// Plays a few notes (an arpeggio and a chord) on the instrument, so that it can be heard without a
  /// MIDI device. Does nothing while the previous demo is still playing.
  pub fn play_demo(&self) {
    demo::play(Arc::clone(&self.midi_queue), &self.demo_playing);
  }
}

/// Asks which audio output and MIDI input to use (where there is a choice and a terminal), plays the
/// instrument on them and keeps it playing until the user quits: Space plays a few demo notes, Enter
/// quits. Without a terminal it uses the default devices and quits on a line on stdin, or when stdin
/// is closed.
pub fn run_standalone<P, F>(max_buffer_size: usize, build_patch: F) -> Result<(), RuntimeError>
where
  P: KahunaPatch + Send + 'static,
  F: FnOnce(u32, usize, &CpalIoNodeFactory) -> P,
{
  let config = standalone::choose_devices()?;
  let running_instrument = start_with(&config, Some(standalone::device_questions()), max_buffer_size, build_patch)?;
  run_until_quit(&running_instrument, || None);
  drop(running_instrument);
  Ok(())
}

/// Keeps a started instrument playing until the user quits, with the keys `run_standalone` describes.
/// `poll` is called about ten times a second, for a host that has other things to do meanwhile; what it
/// returns is printed to stderr.
pub fn run_until_quit(instrument: &RunningInstrument, poll: impl FnMut() -> Option<String>) {
  standalone::run_until_quit(instrument, poll);
}

/// Opens the devices, builds the patch for them and starts playing. The patch is built with the
/// sample rate of the device and gets at most `max_buffer_size` frames per `process` call, whatever
/// buffer size the device delivers. A patch that is
/// changed while it plays clones the factory to create further IO nodes. Startup is described on stderr; nothing is printed while running.
pub fn start<P, F>(config: &RuntimeConfig, max_buffer_size: usize, build_patch: F) -> Result<RunningInstrument, RuntimeError>
where
  P: KahunaPatch + Send + 'static,
  F: FnOnce(u32, usize, &CpalIoNodeFactory) -> P,
{
  start_with(config, None, max_buffer_size, build_patch)
}

/// The names of the audio output devices that are available now.
pub fn list_audio_outputs() -> Result<Vec<String>, RuntimeError> {
  audio::list_outputs()
}

/// The names of the audio input devices that are available now.
pub fn list_audio_inputs() -> Result<Vec<String>, RuntimeError> {
  audio::list_inputs()
}

/// The names of the MIDI input ports that are available now.
pub fn list_midi_inputs() -> Result<Vec<String>, RuntimeError> {
  midi::list_inputs()
}

/// The names of the MIDI output ports that are available now.
pub fn list_midi_outputs() -> Result<Vec<String>, RuntimeError> {
  midi::list_outputs()
}

/// `start`, with `questions` to ask for a device the configuration leaves open once the patch needs it.
fn start_with<P, F>(
  config: &RuntimeConfig,
  questions: Option<DeviceQuestions>,
  max_buffer_size: usize,
  build_patch: F,
) -> Result<RunningInstrument, RuntimeError>
where
  P: KahunaPatch + Send + 'static,
  F: FnOnce(u32, usize, &CpalIoNodeFactory) -> P,
{
  ensure_requested_devices_exist(config)?;
  let output = audio::output_settings(config.audio_output.as_deref(), max_buffer_size)?;
  for line in audio::describe(&output, max_buffer_size) {
    eprintln!("{line}");
  }

  let midi_queue = Arc::new(Mutex::new(Vec::new()));
  let meter = IoMeter::default();
  let midi_connection = connect_midi_input(&config.midi_input, Arc::clone(&midi_queue), meter.clone())?;
  let audio_buffer: AudioBuffer = Arc::new(Mutex::new(AudioBufferData::default()));
  let factory = CpalIoNodeFactory::new(
    Arc::clone(&midi_queue),
    Arc::clone(&audio_buffer),
    config.clone(),
    questions,
    output.stream_config.sample_rate,
    max_buffer_size,
    meter.clone(),
  );
  let patch = build_patch(output.stream_config.sample_rate, max_buffer_size, &factory);

  let stream = start_stream(&output, patch, audio_buffer, max_buffer_size, meter.clone())?;
  Ok(RunningInstrument {
    _stream: stream,
    _midi_connection: midi_connection,
    midi_queue,
    demo_playing: Arc::new(AtomicBool::new(false)),
    meter,
  })
}

/// A device that is opened later, with the patch, is checked up front, so that a wrong name is an error.
fn ensure_requested_devices_exist(config: &RuntimeConfig) -> Result<(), RuntimeError> {
  if let Some(name) = &config.audio_input {
    let available = audio::list_inputs()?;
    if !available.contains(name) {
      return Err(RuntimeError::AudioInputNotFound { name: name.clone(), available });
    }
  }
  if let MidiPort::Named(name) = &config.midi_output {
    let available = midi::list_outputs()?;
    if !available.contains(name) {
      return Err(RuntimeError::MidiOutputNotFound { name: name.clone(), available });
    }
  }
  Ok(())
}

fn connect_midi_input(port: &MidiPort, midi_queue: MidiQueue, meter: IoMeter) -> Result<Option<midir::MidiInputConnection<()>>, RuntimeError> {
  match port {
    MidiPort::First => midi::start_midi(midi_queue, None, meter),
    MidiPort::Named(name) => midi::start_midi(midi_queue, Some(name), meter),
    MidiPort::Disabled => Ok(None),
  }
}

fn start_stream<P>(
  output: &audio::OutputSettings,
  mut patch: P,
  audio_buffer: AudioBuffer,
  max_buffer_size: usize,
  meter: IoMeter,
) -> Result<cpal::Stream, RuntimeError>
where
  P: KahunaPatch + Send + 'static,
{
  let channels = output.stream_config.channels as usize;
  let stream = output
    .device
    .build_output_stream(
      output.stream_config,
      move |samples: &mut [f32], _: &cpal::OutputCallbackInfo| {
        audio::render(&mut patch, &audio_buffer, channels, max_buffer_size, samples);
        meter.record_audio_out(samples);
      },
      |error| eprintln!("[Audio] Error: {error}"),
      None,
    )
    .map_err(|error| RuntimeError::Audio(format!("Cannot open the audio stream on '{}': {error}", output.device_name)))?;
  stream
    .play()
    .map_err(|error| RuntimeError::Audio(format!("Cannot start the audio stream on '{}': {error}", output.device_name)))?;
  Ok(stream)
}
