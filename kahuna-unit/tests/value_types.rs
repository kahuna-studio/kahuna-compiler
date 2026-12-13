//! The value types ports can carry besides numbers and MIDI: any type that may travel through a cable.

#![allow(dead_code)]

use kahuna_core::{KahunaConverter, KahunaModule, ModuleEnv, ValueType};
use kahuna_unit::{kahuna_converter, kahuna_enum, kahuna_module};

#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub struct Frame {
    left: f32,
    right: f32,
}

/// Neither `Copy` nor `Default`, which events do not need.
#[derive(Clone, Debug)]
pub struct Note {
    pitch: u8,
    label: String,
}

#[kahuna_enum]
pub enum Shape {
    Round,
    Square,
}

#[kahuna_module(id = "widener")]
pub struct Widener {
    #[input]
    input: Signal<Frame>,

    #[input]
    shape: Parameter<Option<Shape>>,

    #[input]
    notes: Event<Note>,

    #[output]
    out: Signal<Frame>,
}

impl Widener {
    pub fn init(_env: &ModuleEnv) -> Self {
        Self {}
    }

    pub fn process<'a>(&mut self, inputs: &WidenerInputs<'a>, outputs: &mut WidenerOutputs<'a>) {
        outputs.out.copy_from_slice(inputs.input);
    }
}

#[kahuna_converter(id = "to-shape")]
pub struct ToShape {
    #[input]
    value: Parameter<f32>,

    #[output]
    out: Parameter<Shape>,
}

impl ToShape {
    pub fn init(_env: &ModuleEnv) -> Self {
        Self {}
    }

    pub fn process(&mut self, value: f32, out: &mut Shape) {
        *out = if value < 0.5 { Shape::Round } else { Shape::Square };
    }
}

#[test]
fn every_port_gets_an_alias_for_its_value_type() {
    let _: WidenerInputValue = Frame::default();
    let _: WidenerNotesValue = Note { pitch: 60, label: String::new() };
    let _: WidenerOutValue = Frame::default();
    let _: ToShapeValueValue = 0.5_f32;
}

#[test]
fn the_alias_of_an_optional_parameter_is_the_type_without_the_option() {
    let shape: WidenerShapeValue = Shape::Square;

    assert_eq!(shape, Shape::Square);
}

#[test]
fn the_port_description_names_the_value_type() {
    assert!(Widener::PORTS[0].value_type.matches(&ValueType::of::<Frame>()));
    assert!(Widener::PORTS[1].value_type.matches(&ValueType::of::<Shape>()));
    assert!(Widener::PORTS[2].value_type.matches(&ValueType::of::<Note>()));
    assert!(ToShape::PORTS[1].value_type.matches(&ValueType::of::<Shape>()));
}

#[test]
fn an_enum_starts_with_its_first_variant() {
    assert_eq!(Shape::default(), Shape::Round);
}
