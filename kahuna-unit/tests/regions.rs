//! Regions: units that give every lane of a frame its own values.

#![allow(dead_code)]

use kahuna_core::lane_buffer::{LaneBuffer, LaneWindow};
use kahuna_core::{KahunaRegion, ModuleEnv, PortDirection, StreamKind, ValueType};
use kahuna_unit::kahuna_region;

#[kahuna_region(id = "spread")]
pub struct Spread {
    lanes: usize,

    #[input]
    width: Parameter<f32>,

    #[output]
    position: Parameter<f32>,

    #[output]
    tone: Signal<f32>,
}

impl Spread {
    pub fn init(_env: &ModuleEnv, lanes: usize) -> Self {
        Self { lanes }
    }

    pub fn process(&mut self, width: f32, position: &mut [f32], tone: &mut LaneWindow<f32>) {
        for (lane, value) in position.iter_mut().enumerate() {
            *value = width * lane as f32;
        }
        for lane in 0..tone.lanes() {
            tone.lane_mut(lane).fill(width + lane as f32);
        }
    }
}

#[test]
fn a_region_is_described_by_its_id_and_ports() {
    assert_eq!(Spread::ID, "spread");
    let ports = Spread::PORTS.iter().map(|port| (port.name, port.direction, port.stream_kind)).collect::<Vec<_>>();
    assert_eq!(
        ports,
        [
            ("width", PortDirection::Input, StreamKind::Parameter),
            ("position", PortDirection::Output, StreamKind::Parameter),
            ("tone", PortDirection::Output, StreamKind::Signal),
        ]
    );
    assert!(Spread::PORTS[0].value_type.matches(&ValueType::of::<f32>()));
}

#[test]
fn a_region_is_created_with_its_number_of_lanes() {
    let env = ModuleEnv { sample_rate: 48_000, max_buffer_size: 8 };

    let region = <Spread as KahunaRegion>::new(&env, 4);

    assert_eq!(region.lanes, 4);
}

#[test]
fn every_port_gets_an_alias_for_its_value_type() {
    let _: SpreadWidthValue = 0.5_f32;
    let _: SpreadToneValue = 0.5_f32;
}

#[test]
fn a_region_writes_the_signal_of_its_lanes_into_a_window_of_the_buffer() {
    let env = ModuleEnv { sample_rate: 48_000, max_buffer_size: 4 };
    let mut region = <Spread as KahunaRegion>::new(&env, 2);
    let mut tone = LaneBuffer::<f32>::new(4, 3);
    let mut position = [0.0; 2];

    region.process(1.0, &mut position, &mut tone.window_mut(2, 2));

    assert_eq!(tone.lane(1), [0.0; 3]);
    assert_eq!(tone.lane(2), [1.0; 3]);
    assert_eq!(tone.lane(3), [2.0; 3]);
}
