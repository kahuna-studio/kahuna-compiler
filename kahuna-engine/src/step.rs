//! What an engine does in one block. Nothing here allocates.
//!
//! A step writes wires that come after every wire it reads, since the wires are created in the order the
//! nodes run. Splitting the wires at the first one a step writes therefore gives it its inputs and its
//! outputs at the same time.

use std::ops::Range;

use kahuna_core::dynamic::{Call, Combine, Inputs, Merge, Source, Wire};
use kahuna_core::{MidiEvent, StreamKind};

use crate::schedule::Instance;

/// One node of the patch, in one block.
pub(crate) enum Step {
    MidiIn { instance: usize, output: usize },
    /// The input is an event stream outside of all regions.
    MidiOut { instance: usize, input: usize },
    /// `left` is the wire of the left channel, the one of the right channel follows it.
    AudioIn { instance: usize, left: usize },
    /// The input is a signal outside of all regions.
    AudioOut { instance: usize, left: usize, right: usize },
    Unit(UnitStep),
    Merge(MergeStep),
}

/// A module, converter, region or value operator.
pub(crate) struct UnitStep {
    pub runner: Runner,
    /// One call for every lane the node runs in.
    pub calls: Vec<LaneCall>,
    /// The wires of the output ports, in port order.
    pub outputs: Range<usize>,
}

pub(crate) enum Runner {
    /// One instance per call, in the slots from this one on.
    Instances(usize),
    /// A value operator, which has no instance.
    Operator(fn(Call<'_>)),
}

pub(crate) struct LaneCall {
    pub sources: Vec<Option<Source>>,
    /// The lanes of the outputs this call writes.
    pub lanes: Range<usize>,
    /// Values to compute before the call, which `sources` refers to.
    pub modulations: Vec<Modulation>,
}

/// `start + offset + scale * source + ..`, limited to the range of the port, for one lane of a modulated `f32` parameter.
pub(crate) struct Modulation {
    pub target: Source,
    pub start: Source,
    pub terms: Vec<Term>,
    pub minimum: Option<f32>,
    pub maximum: Option<f32>,
}

/// What one modulation adds: `offset + scale * source`.
pub(crate) struct Term {
    pub offset: f32,
    pub scale: f32,
    pub source: Source,
}

/// Combines the lanes of a region, once for every lane of the regions around it.
pub(crate) struct MergeStep {
    pub merge: fn(Merge<'_>),
    pub combine: Combine,
    pub source: usize,
    pub output: usize,
    pub region_lanes: usize,
    pub outer_lanes: usize,
}

impl Step {
    pub fn run(&mut self, wires: &mut [Wire], instances: &mut [Instance], frames: usize) {
        match self {
            Step::MidiIn { instance, output } => {
                let Instance::MidiIn(node) = &mut instances[*instance] else { unreachable!("the slot holds a MIDI input") };
                node.process(&mut wires[*output].events_mut::<MidiEvent>()[0]);
            }
            Step::MidiOut { instance, input } => {
                let Instance::MidiOut(node) = &mut instances[*instance] else { unreachable!("the slot holds a MIDI output") };
                node.process(&wires[*input].events::<MidiEvent>()[0]);
            }
            Step::AudioIn { instance, left } => {
                let Instance::AudioIn(node) = &mut instances[*instance] else { unreachable!("the slot holds an audio input") };
                let (lefts, rights) = wires.split_at_mut(*left + 1);
                let left_samples = &mut lefts[*left].signal_mut::<f32>().lane_mut(0)[..frames];
                let right_samples = &mut rights[0].signal_mut::<f32>().lane_mut(0)[..frames];
                node.process(left_samples, right_samples);
            }
            Step::AudioOut { instance, left, right } => {
                let Instance::AudioOut(node) = &mut instances[*instance] else { unreachable!("the slot holds an audio output") };
                let left_samples = &wires[*left].signal::<f32>().lane(0)[..frames];
                let right_samples = &wires[*right].signal::<f32>().lane(0)[..frames];
                node.process(left_samples, right_samples);
            }
            Step::Unit(step) => step.run(wires, instances, frames),
            Step::Merge(step) => step.run(wires, frames),
        }
    }
}

impl UnitStep {
    fn run(&mut self, wires: &mut [Wire], instances: &mut [Instance], frames: usize) {
        for (index, call) in self.calls.iter().enumerate() {
            for modulation in &call.modulations {
                modulation.apply(wires, frames);
            }
            let (earlier, rest) = wires.split_at_mut(self.outputs.start);
            let unit_call = Call {
                inputs: Inputs { sources: &call.sources, wires: earlier },
                outputs: &mut rest[..self.outputs.len()],
                lanes: call.lanes.clone(),
                frames,
            };
            match self.runner {
                Runner::Instances(first) => {
                    let Instance::Unit(unit) = &mut instances[first + index] else { unreachable!("the slot holds a unit") };
                    unit.run(unit_call);
                }
                Runner::Operator(run) => run(unit_call),
            }
        }
    }
}

impl Modulation {
    fn apply(&self, wires: &mut [Wire], frames: usize) {
        let (earlier, rest) = wires.split_at_mut(self.target.wire);
        let start = block_value(earlier, self.start, frames);
        let sum = self
            .terms
            .iter()
            .fold(start, |value, term| value + (term.offset + term.scale * block_value(earlier, term.source, frames)));
        let raised = self.minimum.map_or(sum, |minimum| sum.max(minimum));
        let value = self.maximum.map_or(raised, |maximum| raised.min(maximum));
        rest[0].parameters_mut::<f32>()[self.target.lane] = value;
    }
}

/// The value of a parameter, or of a signal at the start of the block.
fn block_value(wires: &[Wire], source: Source, frames: usize) -> f32 {
    let wire = &wires[source.wire];
    match wire.kind() {
        StreamKind::Signal => wire.signal::<f32>().lane(source.lane)[..frames].first().copied().unwrap_or_default(),
        _ => wire.parameters::<f32>()[source.lane],
    }
}

impl MergeStep {
    fn run(&self, wires: &mut [Wire], frames: usize) {
        let (earlier, rest) = wires.split_at_mut(self.output);
        for lane in 0..self.outer_lanes {
            (self.merge)(Merge {
                source: &earlier[self.source],
                lanes: lane * self.region_lanes..(lane + 1) * self.region_lanes,
                output: &mut rest[0],
                lane,
                combine: self.combine,
                frames,
            });
        }
    }
}
