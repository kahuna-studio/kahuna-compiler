//! The type-erased side of a unit, see `kahuna_core::dynamic`: takes the wires of a call, and calls the
//! typed `process` with them.

use kahuna_core::StreamKind;
use kahuna_unit_syntax::model::declaration::operator_declaration::OperatorDeclaration;
use kahuna_unit_syntax::{operator_unit_function, Direction, PortConfiguration, UnitDeclaration};
use proc_macro2::{Ident, TokenStream};
use quote::{format_ident, quote};
use syn::ItemFn;

pub(crate) fn module(struct_name: &Ident, unit: &UnitDeclaration) -> TokenStream {
    let inputs_name = format_ident!("{}Inputs", struct_name);
    let outputs_name = format_ident!("{}Outputs", struct_name);
    let inputs = unit.ports(Direction::Input).enumerate().map(|(index, port)| module_input(index, port));
    let outputs = output_bindings(unit);
    let output_values = unit.ports(Direction::Output).enumerate().map(|(index, port)| lane_output(index, port));

    let run = quote! {
        #outputs
        self.process(
            &#inputs_name::new(#(#inputs),*),
            &mut #outputs_name::new(#(#output_values),*),
        );
    };

    instance(struct_name, run, unit_description(unit, &quote!(kahuna_core::KahunaModule)))
}

pub(crate) fn converter(struct_name: &Ident, unit: &UnitDeclaration) -> TokenStream {
    let inputs = unit.ports(Direction::Input).enumerate().map(|(index, port)| value_input(index, port));
    let outputs = output_bindings(unit);
    let output_values = unit.ports(Direction::Output).enumerate().map(|(index, port)| lane_output(index, port));

    let run = quote! {
        #outputs
        self.process(#(#inputs,)* #(#output_values),*);
    };

    instance(struct_name, run, unit_description(unit, &quote!(kahuna_core::KahunaConverter)))
}

pub(crate) fn region(struct_name: &Ident, unit: &UnitDeclaration) -> TokenStream {
    let inputs = unit.ports(Direction::Input).enumerate().map(|(index, port)| value_input(index, port));
    let outputs = output_bindings(unit);
    let output_values = unit.ports(Direction::Output).enumerate().map(|(index, port)| region_output(index, port));

    let run = quote! {
        #outputs
        self.process(#(#inputs,)* #(#output_values),*);
    };

    instance(struct_name, run, region_description(unit))
}

/// The function next to an operator that describes it. Operators with type parameters or lists can't be
/// used in patches yet, so they get none.
pub(crate) fn value_operator(function: &ItemFn, operator: &OperatorDeclaration) -> Option<TokenStream> {
    let inputs = operator.ports.iter().filter(|port| port.direction == Direction::Input).collect::<Vec<_>>();
    let takes_lists = !operator.fold && inputs.iter().any(|port| port.min_connections.is_some());
    if !operator.type_parameters.is_empty() || takes_lists {
        return None;
    }
    let output = operator.ports.iter().find(|port| port.direction == Direction::Output)?;

    let name = &function.sig.ident;
    let visibility = &function.vis;
    let description_name = format_ident!("{}", operator_unit_function(&name.to_string().replace("r#", "")));
    let input_names = inputs.iter().map(|port| port.identifier.to_string());
    let input_types = inputs.iter().map(|port| format_ident!("{}", port.port_type.name())).collect::<Vec<_>>();
    let output_type = format_ident!("{}", output.port_type.name());

    let run = if operator.fold {
        quote!(call.fold_operator(#name);)
    } else {
        let operands = (0..inputs.len()).map(|index| format_ident!("operand_{}", index)).collect::<Vec<_>>();
        let indices = 0..inputs.len();
        quote! {
            let mut call = call;
            #(let #operands = call.inputs.operand::<#input_types>(#indices, call.frames);)*
            call.write_operator_output(|_frame| #name(#(#operands.at(_frame)),*));
        }
    };

    let signal = wire_type(StreamKind::Signal, &quote!(#output_type));
    let parameter = wire_type(StreamKind::Parameter, &quote!(#output_type));

    Some(quote! {
        #[doc(hidden)]
        #visibility fn #description_name() -> kahuna_core::dynamic::UnitDescription {
            #[allow(unused_imports)]
            use kahuna_core::dynamic::UnmixedWireTypes as _;
            fn run(call: kahuna_core::dynamic::Call<'_>) {
                #run
            }
            kahuna_core::dynamic::UnitDescription::Operator {
                inputs: ::std::vec![#((#input_names, kahuna_core::ValueType::of::<#input_types>())),*],
                signal: #signal,
                parameter: #parameter,
                run,
            }
        }
    })
}

/// The two trait implementations of a unit with an instance.
fn instance(struct_name: &Ident, run: TokenStream, description: TokenStream) -> TokenStream {
    quote! {
        impl kahuna_core::dynamic::DynamicUnit for #struct_name {
            #[allow(unused_variables)]
            fn run(&mut self, call: kahuna_core::dynamic::Call<'_>) {
                #run
            }
        }

        impl kahuna_core::dynamic::DescribedUnit for #struct_name {
            fn description() -> kahuna_core::dynamic::UnitDescription {
                #[allow(unused_imports)]
                use kahuna_core::dynamic::{NoChoices as _, UnmixedWireTypes as _};
                #description
            }
        }
    }
}

/// The description of a module or a converter.
fn unit_description(unit: &UnitDeclaration, unit_trait: &TokenStream) -> TokenStream {
    let choices = input_choices(unit);
    let outputs = output_wire_types(unit);
    quote! {
        kahuna_core::dynamic::UnitDescription::Unit {
            ports: <Self as #unit_trait>::PORTS,
            choices: #choices,
            outputs: #outputs,
            create: |env| ::std::boxed::Box::new(<Self as #unit_trait>::new(env)),
        }
    }
}

fn region_description(unit: &UnitDeclaration) -> TokenStream {
    let choices = input_choices(unit);
    let outputs = output_wire_types(unit);
    quote! {
        kahuna_core::dynamic::UnitDescription::Region {
            ports: <Self as kahuna_core::KahunaRegion>::PORTS,
            choices: #choices,
            outputs: #outputs,
            create: |env, lanes| ::std::boxed::Box::new(<Self as kahuna_core::KahunaRegion>::new(env, lanes)),
        }
    }
}

/// Parameter inputs of an enum type can be given a value without a cable, which the probe finds out.
fn input_choices(unit: &UnitDeclaration) -> TokenStream {
    let choices = unit.ports(Direction::Input).map(|port| {
        let value_type = &port.value_type;
        match port.stream_kind {
            StreamKind::Parameter => {
                quote!(kahuna_core::dynamic::ChoiceProbe::<#value_type>(::std::marker::PhantomData).choices())
            }
            StreamKind::Signal | StreamKind::Event => quote!(::std::option::Option::None),
        }
    });
    quote!(::std::vec![#(#choices),*])
}

fn output_wire_types(unit: &UnitDeclaration) -> TokenStream {
    let wire_types = unit.ports(Direction::Output).map(|port| {
        let value_type = &port.value_type;
        wire_type(port.stream_kind, &quote!(#value_type))
    });
    quote!(::std::vec![#(#wire_types),*])
}

/// Signals and parameters can be merged if their type implements `Mix`, which the probe finds out.
fn wire_type(stream_kind: StreamKind, value_type: &TokenStream) -> TokenStream {
    let probe = quote!(kahuna_core::dynamic::WireTypeProbe::<#value_type>(::std::marker::PhantomData));
    match stream_kind {
        StreamKind::Signal => quote!(#probe.signal()),
        StreamKind::Parameter => quote!(#probe.parameter()),
        StreamKind::Event => quote!(kahuna_core::dynamic::WireType::events::<#value_type>()),
    }
}

/// A module's parameter with a default or declared `Option<T>` takes the `Option`; `Inputs::new` resolves it.
fn module_input(index: usize, port: &PortConfiguration) -> TokenStream {
    if port.stream_kind == StreamKind::Parameter && port.required() == Some(false) {
        let value_type = &port.value_type;
        return quote!(call.inputs.parameter::<#value_type>(#index));
    }
    value_input(index, port)
}

/// An input that `process` takes as it is.
fn value_input(index: usize, port: &PortConfiguration) -> TokenStream {
    let value_type = &port.value_type;
    match port.stream_kind {
        StreamKind::Signal => quote!(call.inputs.signal::<#value_type>(#index, call.frames)),
        StreamKind::Parameter => quote!(call.inputs.parameter::<#value_type>(#index).unwrap_or_default()),
        StreamKind::Event => quote!(call.inputs.events::<#value_type>(#index)),
    }
}

/// Binds the wires of the outputs to `output_0`, `output_1`, .., all borrowed at once.
fn output_bindings(unit: &UnitDeclaration) -> TokenStream {
    let names = (0..unit.ports(Direction::Output).count()).map(output_name).collect::<Vec<_>>();
    if names.is_empty() {
        return TokenStream::new();
    }
    quote! {
        let [#(#names),*] = call.outputs else {
            ::std::panic!("a call needs one wire per output port")
        };
    }
}

/// The output of a module or a converter: the lane it is called for.
fn lane_output(index: usize, port: &PortConfiguration) -> TokenStream {
    let output = output_name(index);
    let value_type = &port.value_type;
    match port.stream_kind {
        StreamKind::Signal => quote!(&mut #output.signal_mut::<#value_type>().lane_mut(call.lanes.start)[..call.frames]),
        StreamKind::Parameter => quote!(&mut #output.parameters_mut::<#value_type>()[call.lanes.start]),
        StreamKind::Event => quote!(&mut #output.events_mut::<#value_type>()[call.lanes.start]),
    }
}

/// The output of a region: all lanes it is called for.
fn region_output(index: usize, port: &PortConfiguration) -> TokenStream {
    let output = output_name(index);
    let value_type = &port.value_type;
    match port.stream_kind {
        StreamKind::Signal => quote!(&mut #output.signal_mut::<#value_type>().window_mut(call.lanes.start, call.lanes.len())),
        StreamKind::Parameter => quote!(&mut #output.parameters_mut::<#value_type>()[call.lanes.clone()]),
        StreamKind::Event => quote!(&mut #output.events_mut::<#value_type>()[call.lanes.clone()]),
    }
}

fn output_name(index: usize) -> Ident {
    format_ident!("output_{}", index)
}
