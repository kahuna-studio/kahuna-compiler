mod adapter;

use kahuna_core::{Rate, StreamKind};
use kahuna_unit_syntax::{
    parse_enum, parse_unit, parse_value_operator, port_value_alias, strip_input_attributes, Direction, PortConfiguration, UnitAttributes,
    UnitKind,
};
use proc_macro::TokenStream;
use quote::{format_ident, quote, quote_spanned};
use syn::ext::IdentExt;
use syn::spanned::Spanned;
use syn::{DeriveInput, ItemFn};

struct GeneratedPort {
    field_declaration: proc_macro2::TokenStream,
    constructor_parameter: proc_macro2::TokenStream,
    constructor_initializer: proc_macro2::TokenStream,
    specification: proc_macro2::TokenStream,
}

#[proc_macro_attribute]
pub fn kahuna_module(attribute: TokenStream, item: TokenStream) -> TokenStream {
    match expand_module(attribute.into(), item.into()) {
        Ok(tokens) => tokens.into(),
        Err(error) => error.to_compile_error().into(),
    }
}

#[proc_macro_attribute]
pub fn kahuna_converter(attribute: TokenStream, item: TokenStream) -> TokenStream {
    match expand_converter(attribute.into(), item.into()) {
        Ok(tokens) => tokens.into(),
        Err(error) => error.to_compile_error().into(),
    }
}

/// A frame around part of a patch that runs once per lane, e.g. once per voice. The inputs come from
/// outside, the outputs hold one value per lane. `init` takes the number of lanes next to the environment.
#[proc_macro_attribute]
pub fn kahuna_region(attribute: TokenStream, item: TokenStream) -> TokenStream {
    match expand_region(attribute.into(), item.into()) {
        Ok(tokens) => tokens.into(),
        Err(error) => error.to_compile_error().into(),
    }
}

/// A pure function as a unit. `range = ..` states how the range of the result follows from those of the
/// inputs, e.g. `range = a + b`.
#[proc_macro_attribute]
pub fn kahuna_value_operator(attribute: TokenStream, item: TokenStream) -> TokenStream {
    match expand_value_operator(attribute.into(), item.into()) {
        Ok(tokens) => tokens.into(),
        Err(error) => error.to_compile_error().into(),
    }
}

/// Marks an enum as the value type of parameter ports, e.g. `Parameter<Option<NoiseColor>>`.
/// The enum gets `Debug`, `Clone`, `Copy`, `PartialEq` and `Eq`, and `Default`, which is its first
/// variant: a parameter or signal starts out with the default of its value type.
/// Lets a struct be combined by a `merge` node: the fields are added and scaled one by one, so every field
/// must be `Mix` itself. The struct also needs `Clone`, `Copy` and `Default`, which `Mix` builds on.
#[proc_macro_derive(Mix)]
pub fn derive_mix(item: TokenStream) -> TokenStream {
    expand_mix(item.into()).unwrap_or_else(syn::Error::into_compile_error).into()
}

#[proc_macro_attribute]
pub fn kahuna_enum(attribute: TokenStream, item: TokenStream) -> TokenStream {
    match expand_enum(attribute.into(), item.into()) {
        Ok(tokens) => tokens.into(),
        Err(error) => error.to_compile_error().into(),
    }
}

fn expand_module(attribute: proc_macro2::TokenStream, item: proc_macro2::TokenStream) -> syn::Result<proc_macro2::TokenStream> {
    let attributes = UnitAttributes::parse(attribute)?;
    let input: DeriveInput = syn::parse2(item)?;
    let struct_name = &input.ident;
    let struct_attributes = &input.attrs;
    let visibility = &input.vis;

    // parse: shared with the compiler's manifest generator, so both agree on id and ports
    let module = parse_unit(UnitKind::Module, &input, &attributes)?;
    let unit_id = &module.id;
    let state_fields = &module.state_fields;

    // generate: pure, infallible — parse_unit already validated everything
    let (input_ports, output_ports): (Vec<&PortConfiguration>, Vec<&PortConfiguration>) = module.ports.iter()
      .partition(|port| port.direction == Direction::Input);

    let generated_input_ports: Vec<GeneratedPort> = input_ports.into_iter().map(generate_input_port).collect();
    let generated_output_ports: Vec<GeneratedPort> = output_ports.into_iter().map(generate_output_port).collect();

    // assemble: project the fields quote needs to repeat over
    let input_field_declarations = generated_input_ports.iter().map(|port| &port.field_declaration);
    let input_constructor_parameters = generated_input_ports.iter().map(|port| &port.constructor_parameter);
    let input_constructor_initializers = generated_input_ports.iter().map(|port| &port.constructor_initializer);
    let input_specifications = generated_input_ports.iter().map(|port| &port.specification);

    let output_field_declarations = generated_output_ports.iter().map(|port| &port.field_declaration);
    let output_constructor_parameters = generated_output_ports.iter().map(|port| &port.constructor_parameter);
    let output_constructor_initializers = generated_output_ports.iter().map(|port| &port.constructor_initializer);
    let output_specifications = generated_output_ports.iter().map(|port| &port.specification);
    let adapter = adapter::module(struct_name, &module);

    // prefixed with the struct name so several modules can share one Rust module
    let inputs_name = format_ident!("{}Inputs", struct_name);
    let outputs_name = format_ident!("{}Outputs", struct_name);
    let value_type_items = module.ports.iter().map(|port| generate_value_type_items(struct_name, port));

    let restart = restart_method(struct_name, false);
    Ok(quote! {
        #(#struct_attributes)*
        #visibility struct #struct_name {
            #(#state_fields),*
        }

        #(#value_type_items)*

        pub struct #inputs_name<'a> {
            #(#input_field_declarations)*
            pub _phantom: ::std::marker::PhantomData<&'a ()>,
        }
        impl<'a> #inputs_name<'a> {
            pub fn new(#(#input_constructor_parameters)*) -> Self {
                Self { #(#input_constructor_initializers)* _phantom: ::std::marker::PhantomData }
            }
        }

        pub struct #outputs_name<'a> {
            #(#output_field_declarations)*
            pub _phantom: ::std::marker::PhantomData<&'a ()>,
        }
        impl<'a> #outputs_name<'a> {
            pub fn new(#(#output_constructor_parameters)*) -> Self {
                Self { #(#output_constructor_initializers)* _phantom: ::std::marker::PhantomData }
            }
        }

        impl kahuna_core::KahunaModule for #struct_name {
            type Inputs<'a> = #inputs_name<'a>;
            type Outputs<'a> = #outputs_name<'a>;
            const ID: &'static str = #unit_id;
            const PORTS: &'static [kahuna_core::PortSpecification] = &[
                #(#input_specifications)*
                #(#output_specifications)*
            ];
            fn new(env: &kahuna_core::ModuleEnv) -> Self {
                Self::init(env)
            }

            #restart
        }

        #adapter
    })
}

fn expand_converter(attribute: proc_macro2::TokenStream, item: proc_macro2::TokenStream) -> syn::Result<proc_macro2::TokenStream> {
    let attributes = UnitAttributes::parse(attribute)?;
    let input: DeriveInput = syn::parse2(item)?;
    let struct_name = &input.ident;
    let struct_attributes = &input.attrs;
    let visibility = &input.vis;

    // parse: shared with the compiler's manifest generator, so both agree on id and ports
    let converter = parse_unit(UnitKind::Converter, &input, &attributes)?;
    let unit_id = &converter.id;
    let state_fields = &converter.state_fields;

    // only the port descriptions: process() takes the input and output values directly
    let specifications = converter.ports(Direction::Input).map(|port| generate_input_port(port).specification)
      .chain(converter.ports(Direction::Output).map(|port| generate_output_port(port).specification));
    let value_type_items = converter.ports.iter().map(|port| generate_value_type_items(struct_name, port));
    let adapter = adapter::converter(struct_name, &converter);

    let restart = restart_method(struct_name, false);
    Ok(quote! {
        #(#struct_attributes)*
        #visibility struct #struct_name {
            #(#state_fields),*
        }

        #(#value_type_items)*

        impl kahuna_core::KahunaConverter for #struct_name {
            const ID: &'static str = #unit_id;
            const PORTS: &'static [kahuna_core::PortSpecification] = &[
                #(#specifications)*
            ];
            fn new(env: &kahuna_core::ModuleEnv) -> Self {
                Self::init(env)
            }

            #restart
        }

        #adapter
    })
}

fn expand_region(attribute: proc_macro2::TokenStream, item: proc_macro2::TokenStream) -> syn::Result<proc_macro2::TokenStream> {
    let attributes = UnitAttributes::parse(attribute)?;
    let input: DeriveInput = syn::parse2(item)?;
    let struct_name = &input.ident;
    let struct_attributes = &input.attrs;
    let visibility = &input.vis;

    // parse: shared with the compiler's manifest generator, so both agree on id and ports
    let region = parse_unit(UnitKind::Region, &input, &attributes)?;
    let unit_id = &region.id;
    let state_fields = &region.state_fields;

    // only the port descriptions: process() takes the input values and the lanes of the outputs directly
    let specifications = region.ports(Direction::Input).map(|port| generate_input_port(port).specification)
      .chain(region.ports(Direction::Output).map(|port| generate_output_port(port).specification));
    let value_type_items = region.ports.iter().map(|port| generate_value_type_items(struct_name, port));
    let adapter = adapter::region(struct_name, &region);

    let restart = restart_method(struct_name, true);
    Ok(quote! {
        #(#struct_attributes)*
        #visibility struct #struct_name {
            #(#state_fields),*
        }

        #(#value_type_items)*

        impl kahuna_core::KahunaRegion for #struct_name {
            const ID: &'static str = #unit_id;
            const PORTS: &'static [kahuna_core::PortSpecification] = &[
                #(#specifications)*
            ];
            fn new(env: &kahuna_core::ModuleEnv, lanes: usize) -> Self {
                Self::init(env, lanes)
            }

            #restart
        }

        #adapter
    })
}

/// `restart` of a unit. It calls `reset`, which is the method of the unit if it has one, since inherent
/// methods take precedence, and otherwise the one of the local trait, which runs `init` again.
fn restart_method(struct_name: &syn::Ident, has_lanes: bool) -> proc_macro2::TokenStream {
    let (lanes_parameter, lanes_argument) = match has_lanes {
        true => (quote!(, lanes: usize), quote!(, lanes)),
        false => (quote!(), quote!()),
    };
    quote! {
        fn restart(&mut self, env: &kahuna_core::ModuleEnv #lanes_parameter) {
            trait ResetByInit {
                fn reset(&mut self, env: &kahuna_core::ModuleEnv #lanes_parameter);
            }
            impl ResetByInit for #struct_name {
                fn reset(&mut self, env: &kahuna_core::ModuleEnv #lanes_parameter) {
                    *self = Self::init(env #lanes_argument);
                }
            }
            self.reset(env #lanes_argument)
        }
    }
}

fn expand_mix(item: proc_macro2::TokenStream) -> syn::Result<proc_macro2::TokenStream> {
    let input: DeriveInput = syn::parse2(item)?;
    let syn::Data::Struct(data) = &input.data else {
        return Err(syn::Error::new(input.ident.span(), "Mix can be derived for structs only: a struct is combined field by field"));
    };

    let name = &input.ident;
    let (impl_generics, type_generics, where_clause) = input.generics.split_for_impl();
    let add = combine_fields(&data.fields, |member| quote!(self.#member), |member| quote!(other.#member), |mine, other| quote!(kahuna_core::Mix::add(#mine, #other)));
    let scale = combine_fields(&data.fields, |member| quote!(self.#member), |_| quote!(factor), |mine, factor| quote!(kahuna_core::Mix::scale(#mine, #factor)));

    Ok(quote! {
        impl #impl_generics kahuna_core::Mix for #name #type_generics #where_clause {
            #[inline]
            fn add(self, other: Self) -> Self {
                #add
            }

            #[inline]
            fn scale(self, factor: f32) -> Self {
                #scale
            }
        }
    })
}

/// Builds `Self { .. }` or `Self(..)` with every field replaced by `combine(own field, argument)`.
/// An error in a field that is not `Mix` points at the type of that field.
fn combine_fields(
    fields: &syn::Fields,
    own: impl Fn(&syn::Member) -> proc_macro2::TokenStream,
    argument: impl Fn(&syn::Member) -> proc_macro2::TokenStream,
    combine: impl Fn(proc_macro2::TokenStream, proc_macro2::TokenStream) -> proc_macro2::TokenStream,
) -> proc_macro2::TokenStream {
    let combined = fields.iter().enumerate().map(|(index, field)| {
        let member = field.ident.clone().map_or_else(|| syn::Member::Unnamed(index.into()), syn::Member::Named);
        let value = combine(own(&member), argument(&member));
        let spanned = quote_spanned!(field.ty.span() => #value);
        match &field.ident {
            Some(name) => quote!(#name: #spanned),
            None => spanned,
        }
    });

    match fields {
        syn::Fields::Named(_) => quote!(Self { #(#combined),* }),
        syn::Fields::Unnamed(_) => quote!(Self(#(#combined),*)),
        syn::Fields::Unit => quote!(Self),
    }
}

fn expand_enum(attribute: proc_macro2::TokenStream, item: proc_macro2::TokenStream) -> syn::Result<proc_macro2::TokenStream> {
    if !attribute.is_empty() {
        return Err(syn::Error::new_spanned(attribute, "#[kahuna_enum] takes no arguments"));
    }
    let mut item: syn::ItemEnum = syn::parse2(item)?;
    parse_enum(&DeriveInput::from(item.clone()))?;

    let name = item.ident.clone();
    let variants = item.variants.iter().map(|variant| variant.ident.clone()).collect::<Vec<_>>();
    let variant_names = variants.iter().map(|variant| variant.unraw().to_string());
    let indices = (0u32..).take(variants.len()).map(proc_macro2::Literal::u32_unsuffixed);
    let choice_trait = quote! {
        impl kahuna_core::KahunaEnum for #name {
            const VARIANTS: &'static [&'static str] = &[#(#variant_names),*];

            fn from_index(index: u32) -> Self {
                match index {
                    #(#indices => Self::#variants,)*
                    _ => Self::default(),
                }
            }
        }
    };

    // parse_enum has checked that there is a first variant
    if let Some(first_variant) = item.variants.first_mut() {
        first_variant.attrs.push(syn::parse_quote!(#[default]));
    }

    Ok(quote! {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
        #item

        #choice_trait
    })
}

fn expand_value_operator(attribute: proc_macro2::TokenStream, item: proc_macro2::TokenStream) -> syn::Result<proc_macro2::TokenStream> {
    let attributes = UnitAttributes::parse(attribute)?;
    let mut function: ItemFn = syn::parse2(item)?;

    // parse: shared with the compiler's manifest generator, so both agree on id and ports
    let operator = parse_value_operator(&function, &attributes)?;
    let adapter = adapter::value_operator(&function, &operator);

    strip_input_attributes(&mut function);
    // generated patch code calls the operator once per sample, from another crate
    if !function.attrs.iter().any(|attribute| attribute.path().is_ident("inline")) {
        function.attrs.push(syn::parse_quote!(#[inline]));
    }

    Ok(quote! {
        #function

        #adapter
    })
}

/// For one port: the alias generated patch code names the wire's type with, and the check that the
/// type may travel through a cable. The check is spanned at the type, so the compiler points there.
fn generate_value_type_items(struct_name: &syn::Ident, port: &PortConfiguration) -> proc_macro2::TokenStream {
    let alias = format_ident!("{}", port_value_alias(&struct_name.to_string(), &port.identifier.to_string()));
    let value_type = &port.value_type;
    let check = match port.stream_kind {
        StreamKind::Signal => quote! { signal_value },
        StreamKind::Parameter => quote! { parameter_value },
        StreamKind::Event => quote! { event_value },
    };

    quote_spanned! { value_type.span() =>
        pub type #alias = #value_type;
        const _: () = kahuna_core::wire::#check::<#value_type>();
    }
}

fn generate_input_port(port: &PortConfiguration) -> GeneratedPort {
    let field_identifier = &port.identifier;
    let value_type = &port.value_type;
    let port_name = port.identifier.to_string();
    let stream_kind_tokens = stream_kind_to_tokens(port.stream_kind);
    let rate_tokens = rate_tokens_for(port);

    let required_tokens = required_to_tokens(port.required());

    let (field_type, constructor_parameter_type, constructor_initializer) =
      match port.stream_kind {
          StreamKind::Parameter => match (&port.default_value, port.optional) {
              // Has a default: the Inputs field stays a concrete T (never Option).
              // The constructor takes Option<T> and resolves the default itself,
              // so process() bodies never see an Option again.
              (Some(default_value), _) => {
                  let default_expression = &default_value.expression;
                  (
                      quote! { #value_type },
                      quote! { Option<#value_type> },
                      quote! { #field_identifier: #field_identifier.unwrap_or(#default_expression), },
                  )
              }
              // Declared `Option<T>` without a default: process() decides what unconnected means.
              (None, true) => (
                  quote! { Option<#value_type> },
                  quote! { Option<#value_type> },
                  quote! { #field_identifier, },
              ),
              (None, false) => (
                  quote! { #value_type },
                  quote! { #value_type },
                  quote! { #field_identifier, },
              ),
          },
          StreamKind::Signal | StreamKind::Event => (
              quote! { &'a [#value_type] },
              quote! { &'a [#value_type] },
              quote! { #field_identifier, },
          ),
      };

    GeneratedPort {
        field_declaration: quote! { pub #field_identifier: #field_type, },
        constructor_parameter: quote! { #field_identifier: #constructor_parameter_type, },
        constructor_initializer,
        specification: quote! {
            kahuna_core::PortSpecification {
                name: #port_name,
                direction: kahuna_core::PortDirection::Input,
                stream_kind: #stream_kind_tokens,
                rate: #rate_tokens,
                required: #required_tokens,
                value_type: kahuna_core::ValueType::of::<#value_type>(),
            },
        },
    }
}

fn generate_output_port(port: &PortConfiguration) -> GeneratedPort {
    let field_identifier = &port.identifier;
    let value_type = &port.value_type;
    let port_name = port.identifier.to_string();
    let stream_kind_tokens = stream_kind_to_tokens(port.stream_kind);
    let rate_tokens = rate_tokens_for(port);

    let field_type = match port.stream_kind {
        StreamKind::Parameter => quote! { &'a mut #value_type },
        StreamKind::Signal => quote! { &'a mut [#value_type] },
        StreamKind::Event => quote! { &'a mut Vec<#value_type> },
    };

    GeneratedPort {
        field_declaration: quote! { pub #field_identifier: #field_type, },
        constructor_parameter: quote! { #field_identifier: #field_type, },
        constructor_initializer: quote! { #field_identifier, },
        specification: quote! {
            kahuna_core::PortSpecification {
                name: #port_name,
                direction: kahuna_core::PortDirection::Output,
                stream_kind: #stream_kind_tokens,
                rate: #rate_tokens,
                required: None,
                value_type: kahuna_core::ValueType::of::<#value_type>(),
            },
        },
    }
}

fn required_to_tokens(required: Option<bool>) -> proc_macro2::TokenStream {
    match required {
        Some(required) => quote! { Some(#required) },
        None => quote! { None },
    }
}

fn rate_tokens_for(port: &PortConfiguration) -> proc_macro2::TokenStream {
    match port.rate() {
        Some(rate) => {
            let rate_tokens = rate_to_tokens(rate);
            quote! { Some(#rate_tokens) }
        }
        None => quote! { None },
    }
}

fn rate_to_tokens(rate: Rate) -> proc_macro2::TokenStream {
    match rate {
        Rate::AudioRate => quote! { kahuna_core::Rate::AudioRate },
        Rate::ControlRate => quote! { kahuna_core::Rate::ControlRate },
    }
}

fn stream_kind_to_tokens(stream_kind: StreamKind) -> proc_macro2::TokenStream {
    match stream_kind {
        StreamKind::Signal => quote! { kahuna_core::StreamKind::Signal },
        StreamKind::Parameter => quote! { kahuna_core::StreamKind::Parameter },
        StreamKind::Event => quote! { kahuna_core::StreamKind::Event },
    }
}
