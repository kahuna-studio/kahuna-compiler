//! Runs a compiled patch inside a plugin host. It is the plugin counterpart of `kahuna-runtime`: the
//! patch stays the same, only its IO nodes differ.
//!
//! The crate of a plugin implements [`Instrument`] for its patch and calls [`export_plugin!`]. The
//! wrapper around the host formats is `nice-plug`, which neither units nor patches get to see.

mod host_io;
mod parameters;
mod player;
mod plugin;

pub use kahuna_core::io_nodes::IoNodeFactory;
pub use kahuna_core::parameters::{ParameterDescriptor, PatchParameters};
pub use kahuna_core::patch::KahunaPatch;
pub use nice_plug;
pub use plugin::KahunaPlugin;

/// What a plugin needs to know about the instrument it plays.
pub trait Instrument: Send + 'static {
  /// The name shown to people.
  const NAME: &'static str;
  /// Who made the instrument; hosts show it as the vendor.
  const CREATOR: &'static str;
  /// `kahuna.{creator}.{handle}`. Hosts find the plugin of a saved project by it, so it never changes.
  const ID: &'static str;
  const VERSION: &'static str;

  /// Which interfaces the patch has besides the audio output, which every plugin has.
  const MIDI_INPUT: bool;
  const MIDI_OUTPUT: bool;
  const AUDIO_INPUT: bool;

  /// What the host can automate, in the order of the values that come with the patch.
  const PARAMETERS: &'static [ParameterDescriptor];

  type Patch: KahunaPatch + Send;

  fn build_patch(
    sample_rate: u32,
    max_buffer_size: usize,
    factory: &dyn IoNodeFactory,
  ) -> (Self::Patch, PatchParameters);
}

/// Makes the library a CLAP and a VST3 plugin that plays `$instrument`. Call it once, in the root of
/// a `cdylib`.
#[macro_export]
macro_rules! export_plugin {
  ($instrument:ty) => {
    $crate::nice_plug::nice_export_clap!($crate::KahunaPlugin<$instrument>);
    $crate::nice_plug::nice_export_vst3!($crate::KahunaPlugin<$instrument>);
  };
}
