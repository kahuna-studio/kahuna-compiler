use std::marker::PhantomData;

pub mod port_manifest;
pub mod midi;
pub mod lane_buffer;
pub mod parameters;
pub mod patch;
pub mod io_nodes;
pub mod mix;
pub mod wire;
pub mod dynamic;

use std::any::TypeId;
pub use crate::midi::MidiEvent;
pub use crate::mix::Mix;
// ============================================================================
// Core Reflection & Metadata Types
// ============================================================================


pub struct Signal<T>(PhantomData<T>);
pub struct Parameter<T>(PhantomData<T>);
pub struct Event<T>(PhantomData<T>);

// The names of these value types stand for a range, which manifests and editors show, see
// `PortRange::implied_by` in `kahuna-unit-syntax`.
pub type Unipolar = f32;
pub type Bipolar = f32;
/// In Hz.
pub type Frequency = f32;

pub type Audio = Signal<Bipolar>;
pub type Control = Parameter<Unipolar>;
pub type Midi = Event<MidiEvent>;

pub trait StreamType {
    type Value: 'static;
    type Input<'a>;
    type Output<'a>;
    const KIND: StreamKind;
    const DEFAULT_RATE: Option<Rate>;
}

impl<T: Copy + Default + 'static> StreamType for Signal<T> {
    type Value = T;
    type Input<'a> = &'a [T];
    type Output<'a> = &'a mut [T];
    const KIND: StreamKind = StreamKind::Signal;
    const DEFAULT_RATE: Option<Rate> = Some(Rate::AudioRate);
}

impl<T: Copy + Default + 'static> StreamType for Parameter<T> {
    type Value = T;
    type Input<'a> = T;
    type Output<'a> = &'a mut T;
    const KIND: StreamKind = StreamKind::Parameter;
    const DEFAULT_RATE: Option<Rate> = Some(Rate::ControlRate);
}

impl<T: Clone + 'static> StreamType for Event<T> {
    type Value = T;
    type Input<'a> = &'a [T];
    type Output<'a> = &'a mut Vec<T>;
    const KIND: StreamKind = StreamKind::Event;
    const DEFAULT_RATE: Option<Rate> = None;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PortDirection {
    Input,
    Output,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamKind {
    Signal,    // Continuous audio/control stream (~)
    Parameter, // Stream carrying parameter updates (@)
    Event,     // Discrete asynchronous events (^)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rate {
    AudioRate,
    ControlRate,
}

/// An enum that parameter ports can carry, implemented by `#[kahuna_enum]`.
pub trait KahunaEnum: Copy + Default + Send + 'static {
    /// The names of the variants, as patches write them, in the order of the source.
    const VARIANTS: &'static [&'static str];

    /// The variant at `index` of `VARIANTS`, the default if there is none.
    fn from_index(index: u32) -> Self;
}

#[derive(Clone, Copy)]
pub struct ValueType {
    pub type_id: fn() -> TypeId,
    pub canonical_path: fn() -> &'static str,
    pub enum_variants: Option<&'static [&'static str]>,
}

impl ValueType {
    pub const fn of<T: 'static>() -> Self {
        Self {
            type_id: TypeId::of::<T>,
            canonical_path: std::any::type_name::<T>,
            enum_variants: None,
        }
    }

    pub const fn of_enum<T: 'static>(variants: &'static [&'static str]) -> Self {
        Self {
            type_id: TypeId::of::<T>,
            canonical_path: std::any::type_name::<T>,
            enum_variants: Some(variants),
        }
    }

    #[inline]
    pub fn matches(&self, other: &ValueType) -> bool {
        (self.type_id)() == (other.type_id)()
    }

    pub fn short_name(&self) -> &'static str {
        (self.canonical_path)()
            .rsplit("::")
            .next()
            .unwrap_or((self.canonical_path)())
    }
}

impl std::fmt::Debug for ValueType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PortType")
            .field("canonical_path", &self.canonical_path)
            .field("enum_variants", &self.enum_variants)
            .finish()
    }
}

impl PartialEq for ValueType {
    fn eq(&self, other: &Self) -> bool {
        self.matches(other)
    }
}

/// Static description of a port for the visual patch editor.
///
/// `required`:
/// - Parameter inputs: `Some(false)` with a `default` or when declared `Parameter<Option<T>>`, else `Some(true)`.
/// - Signal inputs: always `Some(true)`.
/// - Event inputs: always `Some(false)` — unconnected is a valid empty stream.
/// - Outputs: always `None` — the concept doesn't apply to outputs.
#[derive(Debug, Clone, PartialEq)]
pub struct PortSpecification {
    pub name: &'static str,
    pub direction: PortDirection,
    pub stream_kind: StreamKind,
    pub rate: Option<Rate>,
    pub required: Option<bool>,
    pub value_type: ValueType,
}

// ============================================================================
// Module Lifecycle & Environment
// ============================================================================

#[derive(Debug, Clone, Copy)]
pub struct ModuleEnv {
    pub sample_rate: u32,
    pub max_buffer_size: usize,
}

/// `Inputs`/`Outputs` let generated patch code reach a module's I/O structs through the
/// module type alone, e.g. `<SineOsc as KahunaModule>::Inputs::new(..)`.
pub trait KahunaModule: Sized {
    type Inputs<'a>;
    type Outputs<'a>;
    /// Identifies the unit within its crate, e.g. in patch files. Kebab-case; defaults to the
    /// struct name, can be pinned with `#[kahuna_module(id = "...")]` to survive renames.
    const ID: &'static str;
    const PORTS: &'static [PortSpecification];
    fn new(env: &ModuleEnv) -> Self;
    /// Brings the unit back to the state it was created in. That runs `init` again, unless the unit has a
    /// method `pub fn reset(&mut self, env: &ModuleEnv)`. A unit whose `init` allocates needs one that
    /// clears what it has in place, since this is called on the audio thread.
    fn restart(&mut self, env: &ModuleEnv);
}

/// A lightweight transform from one stream into another: exactly one input and one output.
/// Its `process(input, output)` takes the two values directly, without Inputs/Outputs structs.
pub trait KahunaConverter: Sized {
    /// See [`KahunaModule::ID`].
    const ID: &'static str;
    /// The input first, then the output.
    const PORTS: &'static [PortSpecification];
    fn new(env: &ModuleEnv) -> Self;
    /// See [`KahunaModule::restart`].
    fn restart(&mut self, env: &ModuleEnv);
}

/// A frame around part of a patch that runs once per lane, e.g. once per voice. Its inputs come from
/// outside and are read once per block; its outputs hold one value per lane. Its
/// `process(inputs.., outputs..)` takes the values directly, like a converter's:
/// - an event output is `&mut [Vec<T>]`,
/// - a parameter output is `&mut [T]`,
/// - a signal output is `&mut LaneWindow<T>`, the part of the `LaneBuffer` for the lanes of this call,
///
/// each with one entry per lane.
pub trait KahunaRegion: Sized {
    /// See [`KahunaModule::ID`].
    const ID: &'static str;
    /// The inputs first, then the outputs.
    const PORTS: &'static [PortSpecification];
    fn new(env: &ModuleEnv, lanes: usize) -> Self;
    /// See [`KahunaModule::restart`]; the method of a region is
    /// `pub fn reset(&mut self, env: &ModuleEnv, lanes: usize)`.
    fn restart(&mut self, env: &ModuleEnv, lanes: usize);
}
