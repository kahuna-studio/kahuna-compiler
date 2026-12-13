//! The generated unit registry of `kahuna-std`, compiled and run. The fixture is what the registry
//! generator writes; a unit test of the generator keeps it up to date.

use kahuna_core::dynamic::{Call, DynamicUnit, Inputs, Source, UnitDescription, Wire};
use kahuna_core::{KahunaModule, ModuleEnv, PortDirection};
use kahuna_std::modules::adsr_envelope::{AdsrEnvelope, AdsrEnvelopeInputs, AdsrEnvelopeOutputs};

include!("fixtures/registry/kahuna-std.rs");

const ENV: ModuleEnv = ModuleEnv { sample_rate: 48_000, max_buffer_size: 64 };
const FRAMES: usize = 64;

#[test]
fn every_unit_has_one_wire_type_per_output_of_its_type() {
    let registry = unit_registry();

    for unit in ["kahuna-std/adsr", "kahuna-std/to-freq", "kahuna-std/poly"] {
        let (ports, outputs) = match registry.find(unit).unwrap() {
            UnitDescription::Unit { ports, outputs, .. } | UnitDescription::Region { ports, outputs, .. } => (ports, outputs),
            UnitDescription::Operator { .. } => panic!("'{unit}' has no instance"),
        };
        let expected = ports.iter().filter(|port| port.direction == PortDirection::Output).collect::<Vec<_>>();
        assert_eq!(outputs.len(), expected.len(), "{unit}");
        for (wire_type, port) in outputs.iter().zip(expected) {
            assert_eq!(wire_type.kind, port.stream_kind, "{unit}");
            assert!(wire_type.value_type.matches(&port.value_type), "{unit}");
        }
    }
}

#[test]
fn a_module_behind_the_registry_computes_the_same_samples_as_a_direct_call() {
    let registry = unit_registry();
    let UnitDescription::Unit { outputs, create, .. } = registry.find("kahuna-std/adsr").unwrap() else {
        panic!("not a module");
    };
    let mut adapted = create(&ENV);
    let mut direct = <AdsrEnvelope as KahunaModule>::new(&ENV);
    let UnitDescription::Unit { outputs: gates, .. } = registry.find("kahuna-std/to-gate").unwrap() else {
        panic!("not a converter");
    };
    let mut gate = gates[0].create(1, FRAMES);
    let mut envelope = outputs[0].create(1, FRAMES);
    let mut expected = vec![0.0; FRAMES];

    // attack and decay while the gate is open, then the release
    for open in [true, true, true, false, false] {
        gate.parameters_mut::<bool>()[0] = open;
        run(&mut *adapted, std::slice::from_ref(&gate), &[Some(Source { wire: 0, lane: 0 }), None, None, None, None], &mut envelope);
        direct.process(
            &AdsrEnvelopeInputs::new(open, None, None, None, None),
            &mut AdsrEnvelopeOutputs::new(&mut expected),
        );

        assert_eq!(envelope.signal::<f32>().lane(0), expected);
    }
}

#[test]
fn a_folded_operator_behind_the_registry_multiplies_its_connections() {
    let registry = unit_registry();
    let UnitDescription::Operator { parameter, run: multiply, .. } = registry.find("kahuna-std/multiply").unwrap() else {
        panic!("not an operator");
    };
    let mut value = parameter.create(1, FRAMES);
    value.parameters_mut::<f32>()[0] = 3.0;
    let mut product = parameter.create(1, FRAMES);
    let source = Some(Source { wire: 0, lane: 0 });

    multiply(Call {
        inputs: Inputs { sources: &[source, source, source], wires: std::slice::from_ref(&value) },
        outputs: std::slice::from_mut(&mut product),
        lanes: 0..1,
        frames: FRAMES,
    });

    assert_eq!(product.parameters::<f32>(), [27.0]);
}

fn run(unit: &mut dyn DynamicUnit, wires: &[Wire], sources: &[Option<Source>], output: &mut Wire) {
    unit.run(Call {
        inputs: Inputs { sources, wires },
        outputs: std::slice::from_mut(output),
        lanes: 0..1,
        frames: FRAMES,
    });
}
