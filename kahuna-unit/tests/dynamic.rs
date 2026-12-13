//! Units behind the common interface of `kahuna_core::dynamic`, as a host runs them.

#![allow(dead_code)]

use kahuna_core::dynamic::{
    Call, Combine, DescribedUnit, Inputs, Merge, Source, UnitDescription, Wire, WireType,
};
use kahuna_core::lane_buffer::LaneWindow;
use kahuna_core::{ModuleEnv, StreamKind};
use kahuna_unit::{kahuna_converter, kahuna_module, kahuna_region, kahuna_value_operator, Mix};

const ENV: ModuleEnv = ModuleEnv { sample_rate: 48_000, max_buffer_size: 4 };
const FRAMES: usize = 3;

#[derive(Clone, Copy, Default, PartialEq, Debug, Mix)]
pub struct Frame {
    left: f32,
    right: f32,
}

/// Cannot be merged.
#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub struct Tag(u8);

/// Neither `Copy` nor `Default`, which events do not need.
#[derive(Clone, Debug, PartialEq)]
pub struct Note(u8);

/// Scales a stereo signal and reports the notes it got.
#[kahuna_module]
pub struct Panner {
    #[input]
    input: Signal<Frame>,

    #[input(default = 2.0)]
    gain: Parameter<f32>,

    #[input]
    offset: Parameter<Option<f32>>,

    #[input]
    notes: Event<Note>,

    #[output]
    out: Signal<Frame>,

    #[output]
    count: Parameter<f32>,

    #[output]
    echo: Event<Note>,

    #[output]
    tag: Parameter<Tag>,
}

impl Panner {
    pub fn init(_env: &ModuleEnv) -> Self {
        Self {}
    }

    pub fn process<'a>(&mut self, inputs: &PannerInputs<'a>, outputs: &mut PannerOutputs<'a>) {
        let offset = inputs.offset.unwrap_or(0.0);
        for (out, input) in outputs.out.iter_mut().zip(inputs.input) {
            *out = Frame { left: input.left * inputs.gain + offset, right: input.right };
        }
        *outputs.count = inputs.notes.len() as f32;
        outputs.echo.clear();
        outputs.echo.extend_from_slice(inputs.notes);
        *outputs.tag = Tag(7);
    }
}

#[kahuna_converter]
pub struct Double {
    #[input]
    value: Parameter<f32>,

    #[output]
    out: Parameter<f32>,
}

impl Double {
    pub fn init(_env: &ModuleEnv) -> Self {
        Self {}
    }

    pub fn process(&mut self, value: f32, out: &mut f32) {
        *out = value * 2.0;
    }
}

#[kahuna_region]
pub struct Spread {
    #[input]
    width: Parameter<f32>,

    #[output]
    position: Parameter<f32>,

    #[output]
    tone: Signal<f32>,

    #[output]
    notes: Event<Note>,
}

impl Spread {
    pub fn init(_env: &ModuleEnv, _lanes: usize) -> Self {
        Self {}
    }

    pub fn process(&mut self, width: f32, position: &mut [f32], tone: &mut LaneWindow<f32>, notes: &mut [Vec<Note>]) {
        for (lane, value) in position.iter_mut().enumerate() {
            *value = width * lane as f32;
        }
        for (lane, lane_notes) in notes.iter_mut().enumerate() {
            tone.lane_mut(lane).fill(width + lane as f32);
            *lane_notes = vec![Note(lane as u8)];
        }
    }
}

#[kahuna_value_operator(fold = "in")]
pub fn total(a: f32, b: f32) -> f32 {
    a + b
}

#[kahuna_value_operator]
pub fn above(input: f32, #[input(default = 0.0)] threshold: f32) -> bool {
    input > threshold
}

struct Unit {
    outputs: Vec<WireType>,
    run: Box<dyn FnMut(Call<'_>)>,
}

/// An instance of a module or converter, or of a region with `lanes` lanes.
fn instantiate(description: UnitDescription, lanes: usize) -> Unit {
    let (outputs, mut unit) = match description {
        UnitDescription::Unit { outputs, create, .. } => (outputs, create(&ENV)),
        UnitDescription::Region { outputs, create, .. } => (outputs, create(&ENV, lanes)),
        UnitDescription::Operator { .. } => panic!("operators have no instance"),
    };
    Unit { outputs, run: Box::new(move |call| unit.run(call)) }
}

fn wires(wire_types: &[WireType], lanes: usize) -> Vec<Wire> {
    wire_types.iter().map(|wire_type| wire_type.create(lanes, ENV.max_buffer_size)).collect()
}

fn source(wire: usize, lane: usize) -> Option<Source> {
    Some(Source { wire, lane })
}

#[test]
fn a_module_reads_the_lanes_it_is_wired_to_and_writes_its_own() {
    let mut inputs = wires(&[WireType::mixed_signal::<Frame>(), WireType::events::<Note>()], 2);
    inputs[0].signal_mut::<Frame>().lane_mut(1).fill(Frame { left: 1.0, right: 3.0 });
    inputs[1].events_mut::<Note>()[1] = vec![Note(60)];
    let sources = [source(0, 1), None, None, source(1, 1)];

    let mut panner = instantiate(Panner::description(), 0);
    let mut outputs = wires(&panner.outputs, 2);
    (panner.run)(Call { inputs: Inputs { sources: &sources, wires: &inputs }, outputs: &mut outputs, lanes: 1..2, frames: FRAMES });

    let expected = Frame { left: 2.0, right: 3.0 };
    assert_eq!(outputs[0].signal::<Frame>().lane(1), [expected, expected, expected, Frame::default()]);
    assert_eq!(outputs[0].signal::<Frame>().lane(0), [Frame::default(); 4]);
    assert_eq!(outputs[1].parameters::<f32>(), [0.0, 1.0]);
    assert_eq!(outputs[2].events::<Note>()[1], [Note(60)]);
    assert_eq!(outputs[3].parameters::<Tag>(), [Tag(0), Tag(7)]);
}

#[test]
fn a_connected_parameter_replaces_the_default_of_the_module() {
    let mut inputs = wires(&[WireType::mixed_signal::<Frame>(), WireType::mixed_parameter::<f32>()], 1);
    inputs[0].signal_mut::<Frame>().lane_mut(0).fill(Frame { left: 1.0, right: 0.0 });
    inputs[1].parameters_mut::<f32>()[0] = 5.0;
    let sources = [source(0, 0), source(1, 0), source(1, 0), None];

    let mut panner = instantiate(Panner::description(), 0);
    let mut outputs = wires(&panner.outputs, 1);
    (panner.run)(Call { inputs: Inputs { sources: &sources, wires: &inputs }, outputs: &mut outputs, lanes: 0..1, frames: 1 });

    assert_eq!(outputs[0].signal::<Frame>().lane(0)[0], Frame { left: 10.0, right: 0.0 });
}

#[test]
fn a_converter_takes_its_value_and_writes_one() {
    let mut inputs = wires(&[WireType::mixed_parameter::<f32>()], 1);
    inputs[0].parameters_mut::<f32>()[0] = 0.25;

    let mut double = instantiate(Double::description(), 0);
    let mut outputs = wires(&double.outputs, 1);
    (double.run)(Call { inputs: Inputs { sources: &[source(0, 0)], wires: &inputs }, outputs: &mut outputs, lanes: 0..1, frames: FRAMES });

    assert_eq!(outputs[0].parameters::<f32>(), [0.5]);
}

#[test]
fn a_region_writes_only_the_lanes_it_is_called_for() {
    let mut inputs = wires(&[WireType::mixed_parameter::<f32>()], 1);
    inputs[0].parameters_mut::<f32>()[0] = 0.5;

    let mut spread = instantiate(Spread::description(), 2);
    let mut outputs = wires(&spread.outputs, 4);
    (spread.run)(Call { inputs: Inputs { sources: &[source(0, 0)], wires: &inputs }, outputs: &mut outputs, lanes: 2..4, frames: FRAMES });

    assert_eq!(outputs[0].parameters::<f32>(), [0.0, 0.0, 0.0, 0.5]);
    assert_eq!(outputs[1].signal::<f32>().lane(1), [0.0; 4]);
    assert_eq!(outputs[1].signal::<f32>().lane(3), [1.5; 4]);
    assert_eq!(outputs[2].events::<Note>()[3], [Note(1)]);
}

#[test]
fn a_folded_operator_combines_signals_and_parameters_per_sample() {
    let UnitDescription::Operator { signal, run, .. } = total_kahuna_unit() else {
        panic!("not an operator");
    };
    let mut inputs = wires(&[WireType::mixed_signal::<f32>(), WireType::mixed_parameter::<f32>()], 1);
    inputs[0].signal_mut::<f32>().lane_mut(0).copy_from_slice(&[1.0, 2.0, 3.0, 4.0]);
    inputs[1].parameters_mut::<f32>()[0] = 10.0;
    let sources = [source(0, 0), source(1, 0), source(0, 0)];

    let mut outputs = wires(&[signal], 1);
    run(Call { inputs: Inputs { sources: &sources, wires: &inputs }, outputs: &mut outputs, lanes: 0..1, frames: FRAMES });

    assert_eq!(outputs[0].signal::<f32>().lane(0), [12.0, 14.0, 16.0, 0.0]);
}

#[test]
fn an_operator_writes_a_parameter_when_the_host_gives_it_a_parameter_wire() {
    let UnitDescription::Operator { inputs: ports, parameter, run, .. } = above_kahuna_unit() else {
        panic!("not an operator");
    };
    assert_eq!(ports.iter().map(|(name, _)| *name).collect::<Vec<_>>(), ["input", "threshold"]);
    let mut inputs = wires(&[WireType::mixed_parameter::<f32>()], 1);
    inputs[0].parameters_mut::<f32>()[0] = 0.5;

    let mut outputs = wires(&[parameter], 1);
    run(Call { inputs: Inputs { sources: &[source(0, 0), None], wires: &inputs }, outputs: &mut outputs, lanes: 0..1, frames: FRAMES });

    assert_eq!(outputs[0].parameters::<bool>(), [true]);
}

#[test]
fn only_types_with_mix_can_be_merged() {
    let panner = instantiate(Panner::description(), 0);
    let mergeable = panner.outputs.iter().map(|wire_type| wire_type.merge().is_some()).collect::<Vec<_>>();

    // a stereo frame, a number, events, a tag without Mix
    assert_eq!(mergeable, [true, true, true, false]);
    assert_eq!(panner.outputs.iter().map(|wire_type| wire_type.kind).collect::<Vec<_>>(), [
        StreamKind::Signal,
        StreamKind::Parameter,
        StreamKind::Event,
        StreamKind::Parameter,
    ]);
}

#[test]
fn a_merge_adds_or_averages_the_lanes_with_mix() {
    let wire_type = WireType::mixed_signal::<Frame>();
    let mut source = wire_type.create(3, ENV.max_buffer_size);
    for lane in 0..3 {
        source.signal_mut::<Frame>().lane_mut(lane).fill(Frame { left: lane as f32, right: 1.0 });
    }
    let merged = |combine| {
        let mut output = wire_type.create(2, ENV.max_buffer_size);
        wire_type.merge().unwrap()(Merge { source: &source, lanes: 1..3, output: &mut output, lane: 1, combine, frames: 1 });
        output.signal::<Frame>().lane(1)[0]
    };

    assert_eq!(merged(Combine::Sum), Frame { left: 3.0, right: 2.0 });
    assert_eq!(merged(Combine::Average), Frame { left: 1.5, right: 1.0 });
}

#[test]
fn a_merge_collects_events_lane_by_lane() {
    let wire_type = WireType::events::<Note>();
    let mut source = wire_type.create(2, 0);
    source.events_mut::<Note>()[0] = vec![Note(1)];
    source.events_mut::<Note>()[1] = vec![Note(2)];
    let mut output = wire_type.create(1, 0);

    wire_type.merge().unwrap()(Merge { source: &source, lanes: 0..2, output: &mut output, lane: 0, combine: Combine::Sum, frames: 0 });

    assert_eq!(output.events::<Note>()[0], [Note(1), Note(2)]);
}
