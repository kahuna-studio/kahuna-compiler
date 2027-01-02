//! Units behind a common interface, for a host that runs a patch without compiling it.
//!
//! The macros of `kahuna-unit` implement this for every unit, and a generated [`UnitRegistry`] maps
//! `{library}/{unit id}` to the [`UnitDescription`]s of the libraries compiled into a host.
//!
//! The host owns one [`Wire`] per output port and hands a unit a [`Call`]: where its inputs are and
//! which wires it writes. It checks the value types of all connections when it builds its plan, with
//! [`WireType::value_type`] and the types of the input ports, so a mismatch inside a call is a bug of
//! the host and panics. Calls don't allocate.

use std::any::Any;
use std::collections::HashMap;
use std::marker::PhantomData;
use std::ops::Range;

use crate::lane_buffer::LaneBuffer;
use crate::{KahunaEnum, Mix, ModuleEnv, PortSpecification, StreamKind, ValueType};

/// An instance of a module, a converter or a region.
pub trait DynamicUnit: Send {
    /// One block. A module or converter is called once per lane, a region once for all its lanes
    /// inside one lane of the regions around it.
    fn run(&mut self, call: Call<'_>);
}

/// Implemented by the unit macros for modules, converters and regions. Value operators are functions;
/// their description comes from a function `{name}_kahuna_unit()` next to them.
pub trait DescribedUnit {
    fn description() -> UnitDescription;
}

/// What a host needs to know about a unit to connect it and to run it.
pub enum UnitDescription {
    /// A module or a converter: one instance per lane it runs in.
    Unit {
        ports: &'static [PortSpecification],
        /// One per input port, in the order of `ports`: `Some` for a port of an enum type.
        choices: Vec<Option<Choices>>,
        /// One per output port, in the order of `ports`.
        outputs: Vec<WireType>,
        create: fn(&ModuleEnv) -> Box<dyn DynamicUnit>,
    },
    /// A region, created with its number of lanes: one instance per lane of the regions around it.
    Region {
        ports: &'static [PortSpecification],
        /// Like `Unit::choices`.
        choices: Vec<Option<Choices>>,
        /// One per output port, in the order of `ports`.
        outputs: Vec<WireType>,
        create: fn(&ModuleEnv, usize) -> Box<dyn DynamicUnit>,
    },
    /// A value operator: no instance. Its output is a signal or a parameter, as the connections decide.
    Operator {
        /// Name and value type of the parameters, in order. A folded operator has one, which takes
        /// any number of connections.
        inputs: Vec<(&'static str, ValueType)>,
        signal: WireType,
        parameter: WireType,
        run: fn(Call<'_>),
    },
}

/// The units compiled into a host, keyed `{library}/{unit id}` as patches refer to them.
#[derive(Default)]
pub struct UnitRegistry {
    units: HashMap<&'static str, UnitDescription>,
}

impl UnitRegistry {
    pub fn new(units: impl IntoIterator<Item = (&'static str, UnitDescription)>) -> Self {
        Self { units: units.into_iter().collect() }
    }

    pub fn find(&self, unit: &str) -> Option<&UnitDescription> {
        self.units.get(unit)
    }
}

/// One block of one unit.
pub struct Call<'a> {
    pub inputs: Inputs<'a>,
    /// One wire per output port, in port order.
    pub outputs: &'a mut [Wire],
    /// The lanes of the outputs this call writes: one lane for a module, converter or operator,
    /// all lanes of a region.
    pub lanes: Range<usize>,
    pub frames: usize,
}

/// Where an input reads from: a lane of one of the wires.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Source {
    pub wire: usize,
    pub lane: usize,
}

/// The inputs of a call. Constants and modulated values are wires the host has filled, so a unit
/// sees no difference between them and a cable.
#[derive(Clone, Copy)]
pub struct Inputs<'a> {
    /// One entry per input port in port order, `None` where unconnected; for a folded operator one per connection.
    pub sources: &'a [Option<Source>],
    pub wires: &'a [Wire],
}

impl<'a> Inputs<'a> {
    /// The first `frames` samples of a signal, empty if unconnected.
    pub fn signal<T: 'static>(&self, index: usize, frames: usize) -> &'a [T] {
        self.source(index).map_or(&[], |(wire, lane)| &wire.signal::<T>().lane(lane)[..frames])
    }

    pub fn parameter<T: Copy + 'static>(&self, index: usize) -> Option<T> {
        self.source(index).map(|(wire, lane)| wire.parameters::<T>()[lane])
    }

    /// Empty if unconnected.
    pub fn events<T: 'static>(&self, index: usize) -> &'a [T] {
        self.source(index).map_or(&[], |(wire, lane)| &wire.events::<T>()[lane])
    }

    /// The input of a value operator, which may be a signal or a parameter.
    pub fn operand<T: Copy + Default + 'static>(&self, index: usize, frames: usize) -> Operand<'a, T> {
        match self.source(index) {
            Some((wire, lane)) if wire.kind() == StreamKind::Signal => Operand::Block(&wire.signal::<T>().lane(lane)[..frames]),
            Some((wire, lane)) => Operand::Value(wire.parameters::<T>()[lane]),
            None => Operand::Value(T::default()),
        }
    }

    fn source(&self, index: usize) -> Option<(&'a Wire, usize)> {
        self.sources.get(index).copied().flatten().map(|source| (&self.wires[source.wire], source.lane))
    }
}

/// One input of a value operator over a block.
#[derive(Debug, Clone, Copy)]
pub enum Operand<'a, T> {
    Block(&'a [T]),
    Value(T),
}

impl<T: Copy> Operand<'_, T> {
    #[inline]
    pub fn at(&self, frame: usize) -> T {
        match self {
            Operand::Block(samples) => samples[frame],
            Operand::Value(value) => *value,
        }
    }
}

impl Call<'_> {
    /// Writes the output of a value operator: every sample of a signal, or the one value of a parameter.
    #[inline]
    pub fn write_operator_output<T: Copy + Default + 'static>(&mut self, value: impl Fn(usize) -> T) {
        let output = &mut self.outputs[0];
        let lane = self.lanes.start;
        if output.kind() == StreamKind::Signal {
            let samples = &mut output.signal_mut::<T>().lane_mut(lane)[..self.frames];
            for (frame, sample) in samples.iter_mut().enumerate() {
                *sample = value(frame);
            }
        } else {
            output.parameters_mut::<T>()[lane] = value(0);
        }
    }

    /// Applies a folded operator pairwise over all connections, from the first to the last.
    #[inline]
    pub fn fold_operator<T: Copy + Default + 'static>(mut self, operator: impl Fn(T, T) -> T) {
        let inputs = self.inputs;
        let frames = self.frames;
        let lane = self.lanes.start;
        let first = inputs.operand::<T>(0, frames);
        self.write_operator_output(|frame| first.at(frame));

        let output = &mut self.outputs[0];
        for index in 1..inputs.sources.len() {
            let next = inputs.operand::<T>(index, frames);
            if output.kind() == StreamKind::Signal {
                let samples = &mut output.signal_mut::<T>().lane_mut(lane)[..frames];
                for (frame, sample) in samples.iter_mut().enumerate() {
                    *sample = operator(*sample, next.at(frame));
                }
            } else {
                let value = &mut output.parameters_mut::<T>()[lane];
                *value = operator(*value, next.at(0));
            }
        }
    }
}

// ============================================================================
// Wires
// ============================================================================

/// The values of one output port, one entry per lane (a patch without regions has one lane):
/// a signal is a [`LaneBuffer<T>`], a parameter a `Vec<T>`, events a `Vec<Vec<T>>`.
pub struct Wire {
    wire_type: WireType,
    data: Box<dyn Any + Send>,
}

impl Wire {
    pub fn wire_type(&self) -> WireType {
        self.wire_type
    }

    pub fn kind(&self) -> StreamKind {
        self.wire_type.kind
    }

    pub fn signal<T: 'static>(&self) -> &LaneBuffer<T> {
        self.data.downcast_ref().expect("the wire is not a signal of this type")
    }

    pub fn signal_mut<T: 'static>(&mut self) -> &mut LaneBuffer<T> {
        self.data.downcast_mut().expect("the wire is not a signal of this type")
    }

    pub fn parameters<T: 'static>(&self) -> &[T] {
        self.data.downcast_ref::<Vec<T>>().expect("the wire is not a parameter of this type")
    }

    pub fn parameters_mut<T: 'static>(&mut self) -> &mut [T] {
        self.data.downcast_mut::<Vec<T>>().expect("the wire is not a parameter of this type")
    }

    pub fn events<T: 'static>(&self) -> &[Vec<T>] {
        self.data.downcast_ref::<Vec<Vec<T>>>().expect("the wire does not carry events of this type")
    }

    pub fn events_mut<T: 'static>(&mut self) -> &mut [Vec<T>] {
        self.data.downcast_mut::<Vec<Vec<T>>>().expect("the wire does not carry events of this type")
    }
}

/// What a host needs to give an input of an enum type a value without a cable.
#[derive(Debug, Clone, Copy)]
pub struct Choices {
    /// The names of the variants.
    pub options: &'static [&'static str],
    /// The type of a parameter wire that holds a variant.
    pub wire_type: WireType,
    write: fn(&mut Wire, u32),
}

impl Choices {
    pub fn of<T: KahunaEnum>() -> Self {
        Self {
            options: T::VARIANTS,
            wire_type: WireType::parameter::<T>(),
            write: |wire, choice| wire.parameters_mut::<T>()[0] = T::from_index(choice),
        }
    }

    /// Writes the variant at `choice` into the first lane of a wire of `wire_type`.
    pub fn write(&self, wire: &mut Wire, choice: u32) {
        (self.write)(wire, choice)
    }
}

/// How the lanes of a region are combined into one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Combine {
    Sum,
    Average,
}

/// What a `merge` node does: combines `lanes` of `source` into the lane `lane` of `output`,
/// a wire of the same type.
pub struct Merge<'a> {
    pub source: &'a Wire,
    pub lanes: Range<usize>,
    pub output: &'a mut Wire,
    pub lane: usize,
    pub combine: Combine,
    pub frames: usize,
}

/// The stream kind and value type of a wire, with what a host needs to create and merge such wires.
#[derive(Debug, Clone, Copy)]
pub struct WireType {
    pub kind: StreamKind,
    pub value_type: ValueType,
    create: fn(usize, usize) -> Box<dyn Any + Send>,
    merge: Option<fn(Merge<'_>)>,
}

impl WireType {
    /// A signal whose value type does not implement [`Mix`], so it cannot be merged.
    pub fn signal<T: Copy + Default + Send + 'static>() -> Self {
        Self {
            kind: StreamKind::Signal,
            value_type: ValueType::of::<T>(),
            create: |lanes, frames| Box::new(LaneBuffer::<T>::new(lanes, frames)),
            merge: None,
        }
    }

    pub fn mixed_signal<T: Mix + Send>() -> Self {
        Self { merge: Some(merge_signals::<T>), ..Self::signal::<T>() }
    }

    /// A parameter whose value type does not implement [`Mix`], so it cannot be merged.
    pub fn parameter<T: Copy + Default + Send + 'static>() -> Self {
        Self {
            kind: StreamKind::Parameter,
            value_type: ValueType::of::<T>(),
            create: |lanes, _| Box::new(vec![T::default(); lanes]),
            merge: None,
        }
    }

    pub fn mixed_parameter<T: Mix + Send>() -> Self {
        Self { merge: Some(merge_parameters::<T>), ..Self::parameter::<T>() }
    }

    pub fn events<T: Clone + Send + 'static>() -> Self {
        Self {
            kind: StreamKind::Event,
            value_type: ValueType::of::<T>(),
            create: |lanes, _| Box::new((0..lanes).map(|_| Vec::<T>::new()).collect::<Vec<_>>()),
            merge: Some(merge_events::<T>),
        }
    }

    /// A wire with `lanes` lanes, holding defaults or no events.
    pub fn create(&self, lanes: usize, max_buffer_size: usize) -> Wire {
        Wire { wire_type: *self, data: (self.create)(lanes, max_buffer_size) }
    }

    /// `None` if the value type does not implement [`Mix`]. Events can always be merged; they are
    /// collected lane by lane, whatever `combine` says.
    pub fn merge(&self) -> Option<fn(Merge<'_>)> {
        self.merge
    }
}

fn merge_signals<T: Mix>(merge: Merge<'_>) {
    let gain = gain_of(&merge);
    let source = merge.source.signal::<T>();
    let output = &mut merge.output.signal_mut::<T>().lane_mut(merge.lane)[..merge.frames];
    output.fill(T::default());
    for lane in merge.lanes {
        for (mixed, sample) in output.iter_mut().zip(source.lane(lane)) {
            *mixed = Mix::add(*mixed, gain.map_or(*sample, |gain| Mix::scale(*sample, gain)));
        }
    }
}

fn merge_parameters<T: Mix>(merge: Merge<'_>) {
    let gain = gain_of(&merge);
    let values = &merge.source.parameters::<T>()[merge.lanes];
    merge.output.parameters_mut::<T>()[merge.lane] = values
        .iter()
        .map(|value| gain.map_or(*value, |gain| Mix::scale(*value, gain)))
        .fold(T::default(), Mix::add);
}

fn merge_events<T: Clone + 'static>(merge: Merge<'_>) {
    let source = merge.source.events::<T>();
    let output = &mut merge.output.events_mut::<T>()[merge.lane];
    output.clear();
    for lane in merge.lanes {
        output.extend(source[lane].iter().cloned());
    }
}

fn gain_of(merge: &Merge<'_>) -> Option<f32> {
    match merge.combine {
        Combine::Sum => None,
        Combine::Average => Some(1.0 / merge.lanes.len() as f32),
    }
}

// ============================================================================
// Used by the unit macros
// ============================================================================

/// Picks the [`WireType`] of an output port by whether its value type implements [`Mix`]:
/// the inherent methods apply if it does, else those of [`UnmixedWireTypes`].
#[doc(hidden)]
pub struct WireTypeProbe<T>(pub PhantomData<T>);

impl<T: Mix + Send> WireTypeProbe<T> {
    pub fn signal(&self) -> WireType {
        WireType::mixed_signal::<T>()
    }

    pub fn parameter(&self) -> WireType {
        WireType::mixed_parameter::<T>()
    }
}

/// Finds the [`Choices`] of an input port: the inherent method applies if its value type is a
/// [`KahunaEnum`], else the one of [`NoChoices`].
#[doc(hidden)]
pub struct ChoiceProbe<T>(pub PhantomData<T>);

impl<T: KahunaEnum> ChoiceProbe<T> {
    pub fn choices(&self) -> Option<Choices> {
        Some(Choices::of::<T>())
    }
}

#[doc(hidden)]
pub trait NoChoices {
    fn choices(&self) -> Option<Choices> {
        None
    }
}

impl<T> NoChoices for ChoiceProbe<T> {}

#[doc(hidden)]
pub trait UnmixedWireTypes {
    fn signal(&self) -> WireType;

    fn parameter(&self) -> WireType;
}

impl<T: Copy + Default + Send + 'static> UnmixedWireTypes for WireTypeProbe<T> {
    fn signal(&self) -> WireType {
        WireType::signal::<T>()
    }

    fn parameter(&self) -> WireType {
        WireType::parameter::<T>()
    }
}
