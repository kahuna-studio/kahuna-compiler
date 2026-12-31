use kahuna_plugin::{Instrument, IoNodeFactory, ParameterDescriptor, PatchParameters, export_plugin};
use kahuna_synth::patch::Patch;

struct PluginInstrument;

impl Instrument for PluginInstrument {
  const NAME: &'static str = "kahuna-synth";
  const CREATOR: &'static str = "kahuna-studio";
  const ID: &'static str = "kahuna.kahuna-studio.kahuna-synth";
  const VERSION: &'static str = env!("CARGO_PKG_VERSION");
  const MIDI_INPUT: bool = true;
  const MIDI_OUTPUT: bool = false;
  const AUDIO_INPUT: bool = false;
  const PARAMETERS: &'static [ParameterDescriptor] = kahuna_synth::patch::PARAMETERS;

  type Patch = Patch;

  fn build_patch(sample_rate: u32, max_buffer_size: usize, factory: &dyn IoNodeFactory) -> (Patch, PatchParameters) {
    Patch::new(sample_rate, max_buffer_size, factory)
  }
}

export_plugin!(PluginInstrument);
