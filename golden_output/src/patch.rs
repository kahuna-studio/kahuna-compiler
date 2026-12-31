use kahuna_core::io_nodes::{AudioOutputNode, IoNodeFactory, MidiInputNode};
use kahuna_core::lane_buffer::LaneBuffer;
use kahuna_core::midi::MidiEvent;
use kahuna_core::parameters::{ParameterDescriptor, ParameterKind, PatchParameters};
use kahuna_core::patch::{EVENT_CAPACITY, KahunaPatch};
use kahuna_core::{KahunaConverter, KahunaModule, KahunaRegion, ModuleEnv};
use kahuna_std::converters::midi_event_to_frequency_parameter::MidiEventToFrequencyParameter;
use kahuna_std::converters::midi_event_to_gate_parameter::MidiEventToGateParameter;
use kahuna_std::modules::adsr_envelope::AdsrEnvelope;
use kahuna_std::modules::sine_osc::SineOsc;
use kahuna_std::regions::poly::Poly;

pub const PARAMETERS: &[ParameterDescriptor] = &[ParameterDescriptor {
    id: "release",
    name: "Release",
    kind: ParameterKind::Number {
        default: 0.2,
        range: [0.0, 5.0],
        skew: 1.0,
        unit: Some("s"),
    },
}];

#[allow(non_snake_case)]
pub struct PatchState {
    midi_in_0__midi_events: Vec<MidiEvent>,
    poly_0__out: Vec<Vec<MidiEvent>>,
    poly_0__midi_events_to_frequency_parameter_0__out: Vec<f32>,
    poly_0__sine_osc_0__out: LaneBuffer<f32>,
    poly_0__midi_events_to_gate_parameter_0__out: Vec<bool>,
    poly_0__adsr_envelope_0__envelope: LaneBuffer<f32>,
    poly_0__multiply_0__out: LaneBuffer<f32>,
    merge__out: Vec<f32>,
}

impl PatchState {
    pub fn new(poly_0_lanes: usize, max_buffer_size: usize) -> Self {
        Self {
            midi_in_0__midi_events: Vec::with_capacity(EVENT_CAPACITY),
            poly_0__out: (0..poly_0_lanes)
                .map(|_| Vec::with_capacity(EVENT_CAPACITY))
                .collect(),
            poly_0__midi_events_to_frequency_parameter_0__out: vec![0.0; poly_0_lanes],
            poly_0__sine_osc_0__out: LaneBuffer::new(poly_0_lanes, max_buffer_size),
            poly_0__midi_events_to_gate_parameter_0__out: vec![false; poly_0_lanes],
            poly_0__adsr_envelope_0__envelope: LaneBuffer::new(poly_0_lanes, max_buffer_size),
            poly_0__multiply_0__out: LaneBuffer::new(poly_0_lanes, max_buffer_size),
            merge__out: vec![0.0; max_buffer_size],
        }
    }
}

#[allow(non_snake_case)]
pub struct Patch {
    poly_0_lanes: usize,

    midi_in_0: Box<dyn MidiInputNode>,
    poly_0: Poly,
    poly_0__midi_events_to_frequency_parameter_0: Vec<MidiEventToFrequencyParameter>,
    poly_0__sine_osc_0: Vec<SineOsc>,
    poly_0__midi_events_to_gate_parameter_0: Vec<MidiEventToGateParameter>,
    poly_0__adsr_envelope_0: Vec<AdsrEnvelope>,
    audio_out_0: Box<dyn AudioOutputNode>,

    parameters: PatchParameters,
    module_env: ModuleEnv,
    state: PatchState,
}

impl Patch {
    pub fn new(
        sample_rate: u32,
        max_buffer_size: usize,
        factory: &dyn IoNodeFactory,
    ) -> (Self, PatchParameters) {
        let poly_0_lanes: usize = 8;

        let env = ModuleEnv {
            sample_rate,
            max_buffer_size,
        };

        let parameters = PatchParameters::of(PARAMETERS);

        let patch = Self {
            poly_0_lanes,

            midi_in_0: factory.create_midi_in(),

            poly_0: Poly::new(&env, poly_0_lanes),

            poly_0__midi_events_to_frequency_parameter_0: (0..poly_0_lanes)
                .map(|_| MidiEventToFrequencyParameter::new(&env))
                .collect(),

            poly_0__sine_osc_0: (0..poly_0_lanes).map(|_| SineOsc::new(&env)).collect(),

            poly_0__midi_events_to_gate_parameter_0: (0..poly_0_lanes)
                .map(|_| MidiEventToGateParameter::new(&env))
                .collect(),

            poly_0__adsr_envelope_0: (0..poly_0_lanes)
                .map(|_| AdsrEnvelope::new(&env))
                .collect(),

            audio_out_0: factory.create_audio_out(),

            parameters: parameters.clone(),
            module_env: env,

            state: PatchState::new(poly_0_lanes, max_buffer_size),
        };
        (patch, parameters)
    }
}

impl KahunaPatch for Patch {
    fn process(&mut self, frames: usize) {
        let parameter_0 = self.parameters.number(0);

        self.midi_in_0
            .process(&mut self.state.midi_in_0__midi_events);

        self.poly_0.process(
            &self.state.midi_in_0__midi_events,
            &mut self.state.poly_0__out,
        );

        for lane in 0..self.poly_0_lanes {
            self.poly_0__midi_events_to_frequency_parameter_0[lane].process(
                &self.state.poly_0__out[lane],
                &mut self.state.poly_0__midi_events_to_frequency_parameter_0__out[lane],
            );

            self.poly_0__sine_osc_0[lane].process(
                &<SineOsc as KahunaModule>::Inputs::new(
                    self.state.poly_0__midi_events_to_frequency_parameter_0__out[lane],
                ),
                &mut <SineOsc as KahunaModule>::Outputs::new(
                    &mut self.state.poly_0__sine_osc_0__out.lane_mut(lane)[..frames],
                ),
            );

            self.poly_0__midi_events_to_gate_parameter_0[lane].process(
                &self.state.poly_0__out[lane],
                &mut self.state.poly_0__midi_events_to_gate_parameter_0__out[lane],
            );

            self.poly_0__adsr_envelope_0[lane].process(
                &<AdsrEnvelope as KahunaModule>::Inputs::new(
                    self.state.poly_0__midi_events_to_gate_parameter_0__out[lane],
                    None,
                    None,
                    None,
                    Some(parameter_0),
                ),
                &mut <AdsrEnvelope as KahunaModule>::Outputs::new(
                    &mut self
                        .state
                        .poly_0__adsr_envelope_0__envelope
                        .lane_mut(lane)[..frames],
                ),
            );

            {
                let out = &mut self.state.poly_0__multiply_0__out.lane_mut(lane)[..frames];
                for frame in 0..frames {
                    out[frame] = kahuna_std::value_operators::arithmetic::multiply(
                        self.state.poly_0__sine_osc_0__out.lane(lane)[frame],
                        self.state.poly_0__adsr_envelope_0__envelope.lane(lane)[frame],
                    );
                }
            }
        }

        self.state.merge__out[..frames].fill(0.0);
        for lane in 0..self.poly_0_lanes {
            let src = self.state.poly_0__multiply_0__out.lane(lane);
            for i in 0..frames {
                self.state.merge__out[i] += src[i] / self.poly_0_lanes as f32;
            }
        }

        self.audio_out_0.process(
            &self.state.merge__out[..frames],
            &self.state.merge__out[..frames],
        );
    }
    fn reset(&mut self) {
        KahunaRegion::restart(&mut self.poly_0, &self.module_env, self.poly_0_lanes);

        for converter in &mut self.poly_0__midi_events_to_frequency_parameter_0 {
            KahunaConverter::restart(converter, &self.module_env);
        }

        for module in &mut self.poly_0__sine_osc_0 {
            KahunaModule::restart(module, &self.module_env);
        }

        for converter in &mut self.poly_0__midi_events_to_gate_parameter_0 {
            KahunaConverter::restart(converter, &self.module_env);
        }

        for module in &mut self.poly_0__adsr_envelope_0 {
            KahunaModule::restart(module, &self.module_env);
        }
    }
}
