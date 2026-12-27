//! Parses unit declarations from Rust syntax: `#[kahuna_module]`, `#[kahuna_converter]` and `#[kahuna_region]` structs,
//! `#[kahuna_value_operator]` functions, and the `#[kahuna_enum]` enums that parameter ports can carry.
//!
//! Shared by the `kahuna-unit` macros, which generate code from it, and the compiler's
//! manifest generator, which reads unit libraries without compiling them. Keeping one parser
//! guarantees that both always agree on a unit's id and ports.

use heck::{ToKebabCase, ToUpperCamelCase};
use kahuna_core::{Rate, StreamKind};
use syn::parse::ParseStream;
use syn::{Data, DeriveInput, Expr, Field, Fields, GenericArgument, Ident, Lit, PathArguments, Type, UnOp};

mod enum_declaration;
mod operator;
pub mod model;

pub use enum_declaration::{parse_enum, EnumDeclaration, ENUM_MARKER};
pub use operator::{parse_value_operator, strip_input_attributes};
pub use crate::model::declaration::literal::{DefaultValue, LiteralValue};
pub use crate::model::declaration::port_configuration::Direction as Direction;
pub use crate::model::declaration::port_configuration::PortConfiguration as PortConfiguration;
pub use crate::model::declaration::port_range::PortRange;
pub use crate::model::declaration::range_rule::RangeRule;
pub use crate::model::declaration::unit_declaration::UnitDeclaration as UnitDeclaration;
pub use crate::model::declaration::unit_kind::UnitKind as UnitKind;
pub use crate::model::syntax::unit_attributes::UnitAttributes as UnitAttributes;

pub fn parse_unit<'a>(kind: UnitKind, input: &'a DeriveInput, attributes: &UnitAttributes) -> syn::Result<UnitDeclaration<'a>> {
    let marker = kind.marker();
    assert!(!kind.is_operator(), "operators are functions; parse them with parse_value_operator");
    if let Some(fold) = &attributes.fold {
        return Err(syn::Error::new_spanned(fold, format!("`fold` only applies to #[{}]", UnitKind::ValueOperator.marker())));
    }
    if let Some(range) = &attributes.range {
        let marker = UnitKind::ValueOperator.marker();
        return Err(syn::Error::new_spanned(range, format!("`range` as an argument only applies to #[{marker}]")));
    }
    let Data::Struct(data) = &input.data else {
        return Err(syn::Error::new_spanned(input, format!("#[{marker}] only supports structs")));
    };
    let Fields::Named(fields) = &data.fields else {
        return Err(syn::Error::new_spanned(input, format!("#[{marker}] requires named fields")));
    };

    let mut state_fields = Vec::new();
    let mut ports = Vec::new();
    for field in &fields.named {
        match classify_field(field)? {
            None => state_fields.push(field),
            Some(direction) => ports.push(parse_port(direction, field)?),
        }
    }

    match kind {
        UnitKind::Converter => validate_converter_ports(input, &ports)?,
        UnitKind::Region => validate_region_ports(&ports)?,
        _ => {}
    }

    let id = unit_id(attributes, &input.ident)?;

    Ok(UnitDeclaration { kind, id, state_fields, ports })
}

/// A converter transforms one stream into another: exactly one input and one output, and the input
/// is neither optional nor has a default, since a converter without input has nothing to convert.
fn validate_converter_ports(input: &DeriveInput, ports: &[PortConfiguration]) -> syn::Result<()> {
    let count = |direction| ports.iter().filter(|port| port.direction == direction).count();
    if count(Direction::Input) != 1 || count(Direction::Output) != 1 {
        return Err(syn::Error::new_spanned(
            &input.ident,
            "#[kahuna_converter] needs exactly one #[input] and one #[output] field; use #[kahuna_module] for more",
        ));
    }
    if let Some(port) = ports.iter().find(|port| port.default_value.is_some() || port.optional) {
        return Err(syn::Error::new_spanned(
            &port.identifier,
            "converter inputs cannot have a `default` or be an `Option`",
        ));
    }
    Ok(())
}

/// A region's inputs are read once per block, like a converter's input: a region without its input has nothing to
/// distribute, so an input cannot have a `default` or be an `Option`.
fn validate_region_ports(ports: &[PortConfiguration]) -> syn::Result<()> {
    if let Some(port) = ports.iter().find(|port| port.default_value.is_some() || port.optional) {
        return Err(syn::Error::new_spanned(
            &port.identifier,
            "region inputs cannot have a `default` or be an `Option`",
        ));
    }
    Ok(())
}

/// The id a unit gets when none is set explicitly: its struct name in kebab-case.
pub fn default_unit_id(struct_name: &Ident) -> String {
    struct_name.to_string().to_kebab_case()
}

/// The name of the type alias the unit macros define for a port's value type, e.g. `NoiseColorValue`
/// for the port `color` of `Noise`. Generated patch code names the type of a wire through it, since
/// the manifest only has the type as written in the unit, which may not be in scope there.
pub fn port_value_alias(struct_name: &str, port_name: &str) -> String {
    format!("{struct_name}{}Value", port_name.to_upper_camel_case())
}

/// The name of the function the value operator macro defines next to an operator, which describes
/// it to a host that runs patches without compiling them.
pub fn operator_unit_function(function_name: &str) -> String {
    format!("{function_name}_kahuna_unit")
}

/// The explicit id if there is one, else the default; either way it must be a valid id.
pub(crate) fn unit_id(attributes: &UnitAttributes, name: &Ident) -> syn::Result<String> {
    match &attributes.id {
        Some(id) => Ok(id.value()),
        None => {
            let id = default_unit_id(name);
            if is_valid_unit_id(&id) {
                Ok(id)
            } else {
                Err(syn::Error::new_spanned(
                    name,
                    format!("`{id}`, the id derived from this name, is not valid; set one with `id = \"...\"`"),
                ))
            }
        }
    }
}

/// `[a-z][a-z0-9]*(-[a-z0-9]+)*`: units are short names in patches (`kahuna-std/to-freq`), and the
/// IDE builds node ids from them (`to-freq_0`).
pub fn is_valid_unit_id(id: &str) -> bool {
    id.chars().next().is_some_and(|first| first.is_ascii_lowercase())
      && id.split('-').all(|part| {
          !part.is_empty() && part.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
      })
}

/// `None` means a state field; every field is exactly one of state, input, or output.
fn classify_field(field: &Field) -> syn::Result<Option<Direction>> {
    let has_input_attribute = field.attrs.iter().any(|attribute| attribute.path().is_ident("input"));
    let has_output_attribute = field.attrs.iter().any(|attribute| attribute.path().is_ident("output"));

    match (has_input_attribute, has_output_attribute) {
        (false, false) => Ok(None),
        (true, false) => Ok(Some(Direction::Input)),
        (false, true) => Ok(Some(Direction::Output)),
        (true, true) => Err(syn::Error::new_spanned(
            field,
            "a field cannot be both #[input] and #[output]",
        )),
    }
}

fn parse_port(direction: Direction, field: &Field) -> syn::Result<PortConfiguration> {
    let field_identifier = field.ident.clone().unwrap();
    let field_type = &field.ty;

    let attribute = field
      .attrs
      .iter()
      .find(|attribute| attribute.path().is_ident("input") || attribute.path().is_ident("output"))
      .expect("classify_field already guaranteed this field has #[input] or #[output]");

    let last_type_segment = match field_type {
        Type::Path(type_path) => {
            let segments = &type_path.path.segments;
            if segments.len() > 1 {
                return Err(syn::Error::new_spanned(attribute, "Qualified struct names are not supported"));
            }
            segments.last().unwrap()
        }
        _ => return Err(syn::Error::new_spanned(
            attribute,
            "Only types Audio, Control, Midi, Signal<T>, Parameter<T>, and Event<T> are allowed.",
        )),
    };

    let (stream_kind, rate_by_type, value_type) = match last_type_segment.ident.to_string().as_str() {
        "Audio" => (StreamKind::Signal, Some(Rate::AudioRate), syn::parse_quote!(kahuna_core::Bipolar)),
        "Control" => (StreamKind::Parameter, Some(Rate::ControlRate), syn::parse_quote!(kahuna_core::Unipolar)),
        "Midi" => (StreamKind::Event, None, syn::parse_quote!(kahuna_core::MidiEvent)),

        "Signal" => (StreamKind::Signal, Some(Rate::AudioRate), extract_value_type(last_type_segment)?),
        "Parameter" => (StreamKind::Parameter, Some(Rate::ControlRate), extract_value_type(last_type_segment)?),
        "Event" => (StreamKind::Event, None, extract_value_type(last_type_segment)?),

        _ => return Err(syn::Error::new_spanned(
            attribute,
            "Only types Audio, Control, Midi, Signal<T>, Parameter<T>, and Event<T> are allowed.",
        )),
    };

    let (value_type, optional) = split_optional(value_type)?;

    let mut rate_override: Option<Rate> = None;
    let mut default_value: Option<DefaultValue> = None;
    let mut declared_range: Option<PortRange> = None;
    if matches!(attribute.meta, syn::Meta::List(_)) {
        attribute.parse_nested_meta(|meta| {
            if meta.path.is_ident("rate") {
                rate_override = Some(parse_rate_expression(meta.value()?)?);
                Ok(())
            } else if meta.path.is_ident("default") {
                default_value = Some(parse_default_value(meta.value()?.parse()?)?);
                Ok(())
            } else if meta.path.is_ident("range") {
                if stream_kind == StreamKind::Event || is_named(&value_type, "bool") {
                    return Err(meta.error("`range` only applies to numeric signal and parameter ports"));
                }
                declared_range = Some(PortRange::parse(&meta.value()?.parse()?)?);
                Ok(())
            } else {
                Err(meta.error("unknown key; expected `rate`, `default`, or `range`"))
            }
        })?;
    }

    if stream_kind == StreamKind::Event && rate_override.is_some() {
        return Err(syn::Error::new_spanned(
            attribute,
            "Event ports have no rate; `rate = ...` is not applicable here.",
        ));
    }
    if default_value.is_some() && direction == Direction::Output {
        return Err(syn::Error::new_spanned(attribute, "`default` is not applicable to #[output] ports."));
    }
    if default_value.is_some() && stream_kind == StreamKind::Event {
        return Err(syn::Error::new_spanned(
            attribute,
            "Event ports have no default; `default = ...` is not applicable here.",
        ));
    }

    if optional && (stream_kind != StreamKind::Parameter || direction == Direction::Output) {
        return Err(syn::Error::new_spanned(
            field_type,
            "`Option<T>` is only allowed in Parameter inputs, e.g. `Parameter<Option<f32>>`.",
        ));
    }
    if optional && default_value.is_some() {
        return Err(syn::Error::new_spanned(
            attribute,
            "a `default` already makes the port optional; use either it or `Option<T>`.",
        ));
    }

    let range = declared_range.or_else(|| PortRange::implied_by(&last_segment_name(&value_type)));
    if let (Some(range), Some(default)) = (range, &default_value) {
        range.check_default(default)?;
    }

    Ok(PortConfiguration {
        direction,
        identifier: field_identifier,
        stream_kind,
        rate_by_type,
        rate_override,
        default_value,
        optional,
        value_type,
        range,
    })
}

/// The name of a type without its path, e.g. `Unipolar` for `kahuna_core::Unipolar`; empty for
/// types that aren't paths.
fn last_segment_name(value_type: &Type) -> String {
    match value_type {
        Type::Path(type_path) => type_path.path.segments.last().map(|segment| segment.ident.to_string()).unwrap_or_default(),
        _ => String::new(),
    }
}

fn is_named(value_type: &Type, name: &str) -> bool {
    last_segment_name(value_type) == name
}

/// `Option<T>` becomes `(T, true)`, any other type is returned as it is.
fn split_optional(value_type: Type) -> syn::Result<(Type, bool)> {
    let Type::Path(type_path) = &value_type else {
        return Ok((value_type, false));
    };
    match type_path.path.segments.last() {
        Some(segment) if type_path.qself.is_none() && segment.ident == "Option" => {
            Ok((extract_value_type(segment)?, true))
        }
        _ => Ok((value_type, false)),
    }
}

fn parse_default_value(expression: Expr) -> syn::Result<DefaultValue> {
    let literal = literal_value(&expression).ok_or_else(|| {
        syn::Error::new_spanned(&expression, "`default` must be a literal, e.g. `0.5`, `-1`, or `true`")
    })?;
    Ok(DefaultValue { expression, literal })
}

fn literal_value(expression: &Expr) -> Option<LiteralValue> {
    match expression {
        Expr::Lit(literal) => match &literal.lit {
            Lit::Bool(value) => Some(LiteralValue::Bool(value.value)),
            Lit::Int(value) => value.base10_parse().ok().map(LiteralValue::Integer),
            Lit::Float(value) => value.base10_parse().ok().map(LiteralValue::Float),
            _ => None,
        },
        Expr::Unary(unary) if matches!(unary.op, UnOp::Neg(_)) => match literal_value(&unary.expr)? {
            LiteralValue::Integer(value) => Some(LiteralValue::Integer(-value)),
            LiteralValue::Float(value) => Some(LiteralValue::Float(-value)),
            LiteralValue::Bool(_) => None,
        },
        _ => None,
    }
}

fn parse_rate_expression(input: ParseStream) -> syn::Result<Rate> {
    let path: syn::Path = input.parse()?;
    let identifier = path
      .segments
      .last()
      .ok_or_else(|| syn::Error::new_spanned(&path, "expected a Rate variant"))?
      .ident
      .to_string();

    match identifier.as_str() {
        "AudioRate" => Ok(Rate::AudioRate),
        "ControlRate" => Ok(Rate::ControlRate),
        _ => Err(syn::Error::new_spanned(&path, "expected `Rate::AudioRate` or `Rate::ControlRate`")),
    }
}

fn extract_value_type(segment: &syn::PathSegment) -> syn::Result<Type> {
    let PathArguments::AngleBracketed(arguments) = &segment.arguments else {
        return Err(syn::Error::new_spanned(segment, "expected a generic type argument, e.g. Signal<f32>"));
    };

    let mut type_arguments = arguments.args.iter().filter_map(|argument| match argument {
        GenericArgument::Type(argument_type) => Some(argument_type),
        _ => None,
    });

    match (type_arguments.next(), type_arguments.next()) {
        (Some(argument_type), None) => Ok(argument_type.clone()),
        _ => Err(syn::Error::new_spanned(segment, "expected exactly one generic type argument, e.g. Signal<f32>")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_struct(source: &str) -> DeriveInput {
        syn::parse_str(source).unwrap()
    }

    #[test]
    fn the_value_type_alias_of_a_port_is_named_after_the_unit_and_the_port() {
        assert_eq!(port_value_alias("Noise", "color"), "NoiseColorValue");
        assert_eq!(port_value_alias("MidiEventToGateParameter", "midi_events"), "MidiEventToGateParameterMidiEventsValue");
    }

    #[test]
    fn default_id_is_kebab_case_and_keeps_acronyms_together() {
        let input = parse_struct("struct ADSREnvelope {}");
        let module = parse_unit(UnitKind::Module, &input, &UnitAttributes::default()).unwrap();
        assert_eq!(module.id, "adsr-envelope");
    }

    #[test]
    fn explicit_id_wins() {
        let input = parse_struct("struct SineOsc {}");
        let attributes = UnitAttributes::parse("id = \"sine\"".parse().unwrap()).unwrap();
        let module = parse_unit(UnitKind::Module, &input, &attributes).unwrap();
        assert_eq!(module.id, "sine");
    }

    #[test]
    fn accepts_ids_that_match_the_pattern() {
        for id in ["a", "adsr", "to-freq", "osc2", "a-1", "x1-y2-z3"] {
            let tokens = format!("id = \"{id}\"").parse().unwrap();
            assert!(UnitAttributes::parse(tokens).is_ok(), "{id} should be accepted");
        }
    }

    #[test]
    fn rejects_ids_that_do_not_match_the_pattern() {
        for id in ["Sine", "sine_osc", "-sine", "sine-", "sine--osc", "", "1osc", "2-osc", "a b"] {
            let tokens = format!("id = \"{id}\"").parse().unwrap();
            assert!(UnitAttributes::parse(tokens).is_err(), "{id:?} should be rejected");
        }
    }

    #[test]
    fn rejects_a_derived_id_that_is_not_valid() {
        let input = parse_struct("struct _1Osc {}");
        let error = parse_unit(UnitKind::Module, &input, &UnitAttributes::default()).err().expect("invalid id");
        assert!(error.to_string().contains("set one with `id"), "{error}");
    }

    #[test]
    fn reads_literal_defaults_including_negative_numbers() {
        let input = parse_struct(
            "struct Unit { #[input(default = -0.5)] a: Parameter<f32>, #[input(default = true)] b: Parameter<bool> }",
        );
        let module = parse_unit(UnitKind::Module, &input, &UnitAttributes::default()).unwrap();
        let defaults: Vec<_> = module.ports.iter().map(|port| port.default_value.as_ref().unwrap().literal).collect();
        assert_eq!(defaults, [LiteralValue::Float(-0.5), LiteralValue::Bool(true)]);
    }

    #[test]
    fn converter_has_exactly_one_input_and_one_output() {
        let valid = parse_struct("struct Conv { state: u8, #[input] midi_events: Midi, #[output] out: Parameter<f32> }");
        let converter = parse_unit(UnitKind::Converter, &valid, &UnitAttributes::default()).unwrap();
        assert_eq!(converter.id, "conv");
        assert_eq!(converter.state_fields.len(), 1);

        for invalid in [
            "struct Conv { #[output] out: Parameter<f32> }",
            "struct Conv { #[input] a: Midi, #[input] b: Midi, #[output] out: Parameter<f32> }",
            "struct Conv { #[input(default = 1.0)] a: Parameter<f32>, #[output] out: Parameter<f32> }",
            "struct Conv { #[input] a: Parameter<Option<f32>>, #[output] out: Parameter<f32> }",
        ] {
            let input = parse_struct(invalid);
            assert!(parse_unit(UnitKind::Converter, &input, &UnitAttributes::default()).is_err(), "{invalid}");
        }
    }

    #[test]
    fn region_has_inputs_and_outputs_without_defaults() {
        let valid = parse_struct("struct Poly { lanes: Vec<u8>, #[input] midi_events: Midi, #[input] spread: Parameter<f32>, #[output] out: Midi }");
        let region = parse_unit(UnitKind::Region, &valid, &UnitAttributes::default()).unwrap();
        assert_eq!(region.id, "poly");
        assert_eq!(region.state_fields.len(), 1);
        assert_eq!(region.ports(Direction::Input).count(), 2);

        for invalid in [
            "struct Poly { #[input(default = 1.0)] a: Parameter<f32>, #[output] out: Midi }",
            "struct Poly { #[input] a: Parameter<Option<f32>>, #[output] out: Midi }",
        ] {
            let input = parse_struct(invalid);
            assert!(parse_unit(UnitKind::Region, &input, &UnitAttributes::default()).is_err(), "{invalid}");
        }
    }

    #[test]
    fn option_parameter_is_optional_and_keeps_the_inner_value_type() {
        let input = parse_struct("struct Unit { #[input] a: Parameter<Option<f32>>, #[input] b: Parameter<f32> }");
        let module = parse_unit(UnitKind::Module, &input, &UnitAttributes::default()).unwrap();

        let optional = &module.ports[0];
        assert!(optional.optional);
        assert!(optional.default_value.is_none());
        assert_eq!(optional.required(), Some(false));
        assert_eq!(optional.value_type, syn::parse_str::<Type>("f32").unwrap());

        let plain = &module.ports[1];
        assert!(!plain.optional);
        assert_eq!(plain.required(), Some(true));
    }

    #[test]
    fn rejects_option_where_it_has_no_meaning() {
        for invalid in [
            "struct Unit { #[input] a: Signal<Option<f32>> }",
            "struct Unit { #[input] a: Event<Option<f32>> }",
            "struct Unit { #[output] a: Parameter<Option<f32>> }",
            "struct Unit { #[input(default = 1.0)] a: Parameter<Option<f32>> }",
        ] {
            let input = parse_struct(invalid);
            assert!(parse_unit(UnitKind::Module, &input, &UnitAttributes::default()).is_err(), "{invalid}");
        }
    }

    #[test]
    fn value_types_imply_ranges_and_declared_ranges_win() {
        let input = parse_struct(
            "struct Unit { #[input] a: Audio, #[input] b: Control, #[input] c: Parameter<Option<Frequency>>, \
             #[input(range = 0.0..)] d: Parameter<f32>, #[input(range = -2.0..=2.0)] e: Audio, #[input] f: Parameter<f32> }",
        );
        let module = parse_unit(UnitKind::Module, &input, &UnitAttributes::default()).unwrap();
        let ranges: Vec<_> = module.ports.iter().map(|port| port.range.map(PortRange::bounds)).collect();
        assert_eq!(
            ranges,
            [
                Some([Some(-1.0), Some(1.0)]),
                Some([Some(0.0), Some(1.0)]),
                Some([Some(0.0), Some(20_000.0)]),
                Some([Some(0.0), None]),
                Some([Some(-2.0), Some(2.0)]),
                None,
            ]
        );
    }

    #[test]
    fn rejects_defaults_outside_the_range() {
        for source in [
            "struct Unit { #[input(default = 1.5)] a: Parameter<Unipolar> }",
            "struct Unit { #[input(default = -0.5, range = 0.0..)] a: Parameter<f32> }",
            "struct Unit { #[input(range = ..=1.0, default = 2)] a: Parameter<f32> }",
            "struct Unit { #[input(default = 2.0)] a: Control }",
        ] {
            let input = syn::parse_str::<DeriveInput>(source).unwrap();
            let error = parse_unit(UnitKind::Module, &input, &UnitAttributes::default()).err().expect(source);
            assert!(error.to_string().contains("outside the range"), "{source}: {error}");
        }
    }

    #[test]
    fn accepts_defaults_on_the_bounds_of_the_range() {
        let input = syn::parse_str::<DeriveInput>(
            "struct Unit { #[input(default = 0)] a: Parameter<Unipolar>, #[input(default = 1.0)] b: Parameter<Unipolar> }",
        )
        .unwrap();
        assert!(parse_unit(UnitKind::Module, &input, &UnitAttributes::default()).is_ok());
    }

    #[test]
    fn rejects_ranges_without_meaning() {
        for invalid in [
            "struct Unit { #[input(range = ..)] a: Parameter<f32> }",
            "struct Unit { #[input(range = 1.0..=0.0)] a: Parameter<f32> }",
            "struct Unit { #[input(range = 0.0..=MAX)] a: Parameter<f32> }",
            "struct Unit { #[input(range = 0.0..=1.0)] a: Parameter<bool> }",
            "struct Unit { #[input(range = 0.0..=1.0)] a: Midi }",
        ] {
            let input = parse_struct(invalid);
            assert!(parse_unit(UnitKind::Module, &input, &UnitAttributes::default()).is_err(), "{invalid}");
        }
    }

    #[test]
    fn rejects_non_literal_defaults() {
        let input = parse_struct("struct Unit { #[input(default = SOME_CONST)] a: Parameter<f32> }");
        assert!(parse_unit(UnitKind::Module, &input, &UnitAttributes::default()).is_err());
    }
}
