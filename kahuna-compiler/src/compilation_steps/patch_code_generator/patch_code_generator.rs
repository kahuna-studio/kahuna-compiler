use kahuna_patch::catalog::ValueType;
use kahuna_patch::analysis::{Operand, Modulation, rust_name, AnalyzedNode, AnalyzedPatch, Behavior, BufferRef, Connection, Constant, Domain, MergeMode, ResolvedInput};
use kahuna_patch::catalog::{Arity, CallStyle, UnitSpec, ValueKind};
use kahuna_patch::parameters::{AnalyzedParameter, ParameterValues};
use eyre::{bail, ensure, eyre, Result, WrapErr};
use proc_macro2::{Span, Ident, TokenStream};
use quote::{format_ident, quote};

pub fn generate_patch_source(patch: &AnalyzedPatch) -> Result<String> {
  let tokens = emit_file(patch)?;
  let file = syn::parse2::<syn::File>(tokens).wrap_err("generated tokens are not valid Rust")?;
  Ok(prettyplease::unparse(&file))
}

fn emit_file(patch: &AnalyzedPatch) -> Result<TokenStream> {
  let imports = emit_imports();
  let parameters = emit_parameters(&patch.parameters);
  let state = emit_state(patch);
  let patch_type = emit_patch(patch)?;
  let process = emit_process(patch)?;

  Ok(quote! {
        #imports
        #parameters
        #state
        #patch_type
        #process
    })
}

fn emit_imports() -> TokenStream {
  quote! {
        #[allow(unused_imports)]
        use kahuna_core::{
            io_nodes::{AudioOutputNode, IoNodeFactory, MidiInputNode},
            lane_buffer::LaneBuffer,
            midi::MidiEvent,
            patch::KahunaPatch,
            KahunaConverter, KahunaModule, KahunaRegion, Mix, ModuleEnv,
        };
        #[allow(unused_imports)]
        use kahuna_core::parameters::{ParameterDescriptor, ParameterKind, PatchParameters};
    }
}

// ---------------------------------------------------------------------------
// Parameters: what a host can automate, in the order of the patch
// ---------------------------------------------------------------------------

fn emit_parameters(parameters: &[AnalyzedParameter]) -> TokenStream {
  let descriptors = parameters.iter().map(emit_descriptor);
  quote! {
        pub const PARAMETERS: &[ParameterDescriptor] = &[#(#descriptors),*];
    }
}

fn emit_descriptor(parameter: &AnalyzedParameter) -> TokenStream {
  let AnalyzedParameter { id, name, values, .. } = parameter;
  let kind = match values {
    ParameterValues::Number { default, range: [low, high], skew, unit } => {
      let unit = match unit {
        Some(unit) => quote!(Some(#unit)),
        None => quote!(None),
      };
      quote!(ParameterKind::Number { default: #default, range: [#low, #high], skew: #skew, unit: #unit })
    }
    ParameterValues::Toggle { default } => quote!(ParameterKind::Toggle { default: #default }),
    ParameterValues::Choice { default, type_path, .. } => {
      let enum_type = type_tokens(type_path);
      quote!(ParameterKind::Choice { default: #default, options: <#enum_type as kahuna_core::KahunaEnum>::VARIANTS })
    }
  };
  quote!(ParameterDescriptor { id: #id, name: #name, kind: #kind })
}

// ---------------------------------------------------------------------------
// State: one buffer per output port
// ---------------------------------------------------------------------------

fn emit_state(patch: &AnalyzedPatch) -> TokenStream {
  let buffers = patch
    .nodes
    .iter()
    .flat_map(|node| node.outputs.iter())
    .collect::<Vec<_>>();
  let field_idents = buffers
    .iter()
    .map(|buffer| buffer_field(buffer))
    .collect::<Vec<_>>();
  let field_types = buffers.iter().map(|buffer| buffer_type(buffer));
  let initializers = buffers.iter().map(|buffer| buffer_initializer(buffer));
  let voice_parameters = patch
    .regions()
    .iter()
    .map(|region| lanes_ident(&region.id))
    .collect::<Vec<_>>();

  quote! {
        #[allow(non_snake_case)]
        pub struct PatchState {
            #(#field_idents: #field_types,)*
        }

        impl PatchState {
            pub fn new(#(#voice_parameters: usize,)* max_buffer_size: usize) -> Self {
                Self {
                    #(#field_idents: #initializers,)*
                }
            }
        }
    }
}

fn buffer_type(buffer: &BufferRef) -> TokenStream {
  let value = value_type_path(buffer);
  match (buffer.kind, &buffer.domain) {
    (ValueKind::Events, Domain::Mono) => quote!(Vec<#value>),
    (ValueKind::Events, Domain::Lanes { .. }) => quote!(Vec<Vec<#value>>),
    (ValueKind::Signal, Domain::Mono) => quote!(Vec<#value>),
    (ValueKind::Signal, Domain::Lanes { .. }) => quote!(LaneBuffer<#value>),
    (ValueKind::Parameter, Domain::Mono) => quote!(#value),
    (ValueKind::Parameter, Domain::Lanes { .. }) => quote!(Vec<#value>),
    (ValueKind::Number, _) => unreachable!("Number is a port kind, never the kind of a buffer"),
  }
}

/// Signals and parameters start out as the default of their value type; the type is inferred from the field.
fn buffer_initializer(buffer: &BufferRef) -> TokenStream {
  match (buffer.kind, &buffer.domain) {
    (ValueKind::Events, Domain::Mono) => event_buffer(),
    (ValueKind::Events, Domain::Lanes { path }) => {
      let lanes = lane_count(path, &quote!());
      let buffer = event_buffer();
      quote!((0..#lanes).map(|_| #buffer).collect())
    }
    (ValueKind::Signal, Domain::Mono) => quote!(vec![Default::default(); max_buffer_size]),
    (ValueKind::Signal, Domain::Lanes { path }) => {
      let lanes = lane_count(path, &quote!());
      quote!(LaneBuffer::new(#lanes, max_buffer_size))
    }
    (ValueKind::Parameter, Domain::Mono) => quote!(Default::default()),
    (ValueKind::Parameter, Domain::Lanes { path }) => {
      let lanes = lane_count(path, &quote!());
      quote!(vec![Default::default(); #lanes])
    }
    (ValueKind::Number, _) => unreachable!("Number is a port kind, never the kind of a buffer"),
  }
}

/// Has its capacity from the start, so the audio thread does not allocate when events arrive.
fn event_buffer() -> TokenStream {
  quote!(Vec::with_capacity(kahuna_core::patch::EVENT_CAPACITY))
}

// ---------------------------------------------------------------------------
// Patch struct and constructor: one instance per node (one per lane in poly regions)
// ---------------------------------------------------------------------------

struct InstanceCode {
  ident: Ident,
  field_type: TokenStream,
  initializer: TokenStream,
}

fn emit_patch(patch: &AnalyzedPatch) -> Result<TokenStream> {
  let instances = patch
    .nodes
    .iter()
    .map(instance_code)
    .collect::<Result<Vec<_>>>()?
    .into_iter()
    .flatten()
    .collect::<Vec<_>>();

  let regions = patch.regions();
  let voice_idents = regions
    .iter()
    .map(|region| lanes_ident(&region.id))
    .collect::<Vec<_>>();
  let voice_counts = regions
    .iter()
    .map(|region| region.lanes)
    .collect::<Vec<_>>();

  let instance_idents = instances
    .iter()
    .map(|instance| &instance.ident)
    .collect::<Vec<_>>();
  let instance_types = instances
    .iter()
    .map(|instance| &instance.field_type)
    .collect::<Vec<_>>();
  let instance_initializers = instances
    .iter()
    .map(|instance| &instance.initializer)
    .collect::<Vec<_>>();

  // without a parameter that has an effect, nothing would read the field
  let has_bound_parameters = bound_parameters(patch).next().is_some();
  let parameter_field = has_bound_parameters.then(|| quote!(parameters: PatchParameters,));
  let parameter_initializer = has_bound_parameters.then(|| quote!(parameters: parameters.clone(),));

  Ok(quote! {
        #[allow(non_snake_case)]
        pub struct Patch {
            #(#voice_idents: usize,)*
            #(#instance_idents: #instance_types,)*
            #parameter_field
            module_env: ModuleEnv,
            state: PatchState,
        }

        impl Patch {
            #[allow(unused_variables)]
            pub fn new(
                sample_rate: u32,
                max_buffer_size: usize,
                factory: &dyn IoNodeFactory,
            ) -> (Self, PatchParameters) {
                #(let #voice_idents: usize = #voice_counts;)*

                let env = ModuleEnv {
                    sample_rate,
                    max_buffer_size,
                };
                let parameters = PatchParameters::of(PARAMETERS);

                let patch = Self {
                    #(#voice_idents,)*
                    #(#instance_idents: #instance_initializers,)*
                    #parameter_initializer
                    module_env: env,
                    state: PatchState::new(#(#voice_idents,)* max_buffer_size),
                };
                (patch, parameters)
            }
        }
    })
}

fn instance_code(node: &AnalyzedNode) -> Result<Option<InstanceCode>> {
  let ident = instance_ident(node);

  let types_and_initializer = match &node.behavior {
    Behavior::MidiIn => Some((
      quote!(Box<dyn MidiInputNode>),
      quote!(factory.create_midi_in()),
    )),
    Behavior::MidiOut => Some((
      quote!(Box<dyn kahuna_core::io_nodes::MidiOutputNode>),
      quote!(factory.create_midi_out()),
    )),
    Behavior::AudioIn => Some((
      quote!(Box<dyn kahuna_core::io_nodes::AudioInputNode>),
      quote!(factory.create_audio_in()),
    )),
    Behavior::AudioOut => Some((
      quote!(Box<dyn AudioOutputNode>),
      quote!(factory.create_audio_out()),
    )),
    Behavior::Region { spec, .. } => Some(region_instance(&node.id, spec, &node.run_domain)?),
    // value operators are plain functions without an instance
    Behavior::Unit { spec } if matches!(spec.call_style, CallStyle::ValueOperator { .. }) => None,
    Behavior::Unit { spec } => Some(unit_instance(spec, &node.run_domain)?),
    Behavior::Merge { .. } => None,
  };

  Ok(types_and_initializer.map(|(field_type, initializer)| InstanceCode {
    ident,
    field_type,
    initializer,
  }))
}

/// A region is created with its number of lanes, once for each lane of the regions around it.
fn region_instance(id: &str, spec: &UnitSpec, domain: &Domain) -> Result<(TokenStream, TokenStream)> {
  let unit_type = parse_path(&spec.type_path)?;
  let lanes = lanes_ident(id);

  Ok(match domain {
    Domain::Mono => (quote!(#unit_type), quote!(<#unit_type as KahunaRegion>::new(&env, #lanes))),
    Domain::Lanes { path } => {
      let outer_lanes = lane_count(path, &quote!());
      (
        quote!(Vec<#unit_type>),
        quote!((0..#outer_lanes).map(|_| <#unit_type as KahunaRegion>::new(&env, #lanes)).collect()),
      )
    }
  })
}

fn unit_instance(spec: &UnitSpec, domain: &Domain) -> Result<(TokenStream, TokenStream)> {
  let unit_type = parse_path(&spec.type_path)?;

  Ok(match domain {
    Domain::Mono => (quote!(#unit_type), quote!(#unit_type::new(&env))),
    Domain::Lanes { path } => {
      let lanes = lane_count(path, &quote!());
      (
        quote!(Vec<#unit_type>),
        quote!((0..#lanes).map(|_| #unit_type::new(&env)).collect()),
      )
    }
  })
}

// ---------------------------------------------------------------------------
// Process: nodes in topological order, consecutive poly nodes share one lane loop
// ---------------------------------------------------------------------------

enum ProcessStep<'patch> {
  Single(&'patch AnalyzedNode),
  Lanes {
    path: &'patch [String],
    nodes: &'patch [AnalyzedNode],
  },
}

fn emit_process(patch: &AnalyzedPatch) -> Result<TokenStream> {
  let steps = group_into_steps(&patch.nodes)
    .iter()
    .map(emit_step)
    .collect::<Result<Vec<_>>>()?;

  let restarts = patch.nodes.iter().filter_map(restart_call);
  // Read once per block, so that all lanes get the same value.
  let parameter_reads = bound_parameters(patch).map(|index| emit_parameter_read(index, &patch.parameters[index]));

  Ok(quote! {
        impl KahunaPatch for Patch {
            fn process(&mut self, frames: usize) {
                #(#parameter_reads)*
                #(#steps)*
            }

            fn reset(&mut self) {
                #(#restarts)*
            }
        }
    })
}

/// The indices of the parameters an input starts from, in the order of the patch.
fn bound_parameters(patch: &AnalyzedPatch) -> impl Iterator<Item = usize> {
  (0..patch.parameters.len()).filter(|index| {
    patch.nodes.iter().flat_map(|node| &node.inputs).any(|input| {
      input.parameter == Some(*index) || input.values.iter().any(|value| value.parameter == Some(*index))
    })
  })
}

fn emit_parameter_read(index: usize, parameter: &AnalyzedParameter) -> TokenStream {
  let variable = parameter_ident(index);
  match &parameter.values {
    ParameterValues::Number { .. } => quote!(let #variable = self.parameters.number(#index);),
    ParameterValues::Toggle { .. } => quote!(let #variable = self.parameters.toggle(#index);),
    ParameterValues::Choice { type_path, .. } => {
      let enum_type = type_tokens(type_path);
      quote!(let #variable = <#enum_type as kahuna_core::KahunaEnum>::from_index(self.parameters.choice(#index));)
    }
  }
}

/// Restarts the instances of a node, if it has any. IO nodes belong to the host, which resets them itself.
fn restart_call(node: &AnalyzedNode) -> Option<TokenStream> {
  let ident = instance_ident(node);
  let in_lanes = node.run_domain != Domain::Mono;
  let (unit_trait, lanes) = match &node.behavior {
    Behavior::Region { .. } => {
      let lanes = lanes_ident(&node.id);
      (quote!(KahunaRegion), quote!(, self.#lanes))
    }
    Behavior::Unit { spec } => match spec.call_style {
      CallStyle::Module => (quote!(KahunaModule), quote!()),
      CallStyle::Converter => (quote!(KahunaConverter), quote!()),
      CallStyle::Region | CallStyle::ValueOperator { .. } => return None,
    },
    _ => return None,
  };

  Some(match in_lanes {
    false => quote!(#unit_trait::restart(&mut self.#ident, &self.module_env #lanes);),
    true => quote! {
      for unit in &mut self.#ident {
        #unit_trait::restart(unit, &self.module_env #lanes);
      }
    },
  })
}

fn group_into_steps(nodes: &[AnalyzedNode]) -> Vec<ProcessStep<'_>> {
  nodes
    .chunk_by(|left, right| left.run_domain == right.run_domain)
    .flat_map(|run| match &run[0].run_domain {
      Domain::Mono => run.iter().map(ProcessStep::Single).collect::<Vec<_>>(),
      Domain::Lanes { path } => vec![ProcessStep::Lanes {
        path,
        nodes: run,
      }],
    })
    .collect()
}

fn emit_step(step: &ProcessStep) -> Result<TokenStream> {
  match step {
    ProcessStep::Single(node) => emit_node_call(node),
    ProcessStep::Lanes { path, nodes } => {
      let lanes = lane_count(path, &quote!(self.));
      let calls = nodes
        .iter()
        .map(emit_node_call)
        .collect::<Result<Vec<_>>>()?;

      Ok(quote! {
                for lane in 0..#lanes {
                    #(#calls)*
                }
            })
    }
  }
}

fn emit_node_call(node: &AnalyzedNode) -> Result<TokenStream> {
  let instance = instance_expression(node);

  match &node.behavior {
    Behavior::MidiIn => {
      let events = whole_buffer_mut(only_output(node)?);
      Ok(quote!(#instance.process(#events);))
    }
    Behavior::Region { .. } => emit_region_call(node),
    Behavior::MidiOut => {
      let events = read_expression(&only_connection(node)?.source, &node.run_domain);
      Ok(quote!(#instance.process(#events);))
    }
    Behavior::AudioIn => {
      let channels = node.outputs.iter().map(write_expression);
      Ok(quote!(#instance.process(#(#channels),*);))
    }
    Behavior::AudioOut => {
      let channels = node
        .inputs
        .iter()
        .map(|input| Ok(read_expression(&first_connection(node, input)?.source, &node.run_domain)))
        .collect::<Result<Vec<_>>>()?;
      Ok(quote!(#instance.process(#(#channels),*);))
    }
    Behavior::Merge { mode } => emit_merge(node, *mode),
    Behavior::Unit { spec } => emit_unit_call(node, spec),
  }
}

/// What a merge reads and writes, and how many lanes of the region it combines.
struct MergeFields {
  lanes: Ident,
  source: Ident,
  output: Ident,
  mode: MergeMode,
  /// Whether the region it is in has another region around it. Then it combines the lanes for every lane
  /// of that outer region, with `lane` the lane of the outer region.
  inside_another_region: bool,
}

/// Combines the lanes of the region it is in. Signals and parameters are summed or averaged, and their
/// values can be of any type that implements `Mix`. Events are put one after another, lane by lane.
fn emit_merge(node: &AnalyzedNode, mode: MergeMode) -> Result<TokenStream> {
  let source = &only_connection(node)?.source;
  let Some((region, outer_path)) = source.domain.path().split_last() else {
    bail!("merge node '{}' is not fed by a region", node.id);
  };
  let fields = MergeFields {
    lanes: lanes_ident(region),
    source: buffer_field(source),
    output: buffer_field(only_output(node)?),
    mode,
    inside_another_region: !outer_path.is_empty(),
  };

  // The values are combined with `Mix`; rustc reports a value type that does not implement it.
  match source.kind {
    ValueKind::Signal => Ok(emit_signal_merge(&fields)),
    ValueKind::Parameter => Ok(emit_parameter_merge(&fields)),
    ValueKind::Events => emit_event_merge(node, &fields),
    ValueKind::Number => unreachable!("Number is a port kind, never the kind of a buffer"),
  }
}

fn emit_signal_merge(fields: &MergeFields) -> TokenStream {
  let MergeFields { lanes, source, output, .. } = fields;
  let contribution = match fields.mode {
    MergeMode::Average => quote!(Mix::scale(lane_samples[frame], gain)),
    MergeMode::Sum => quote!(lane_samples[frame]),
  };
  let gain = gain_of(fields);

  if !fields.inside_another_region {
    return quote! {
        self.state.#output[..frames].fill(Default::default());
        #gain
        for lane in 0..self.#lanes {
            let lane_samples = self.state.#source.lane(lane);
            for frame in 0..frames {
                self.state.#output[frame] = Mix::add(self.state.#output[frame], #contribution);
            }
        }
    };
  }

  quote! {
        {
            #gain
            self.state.#output.lane_mut(lane)[..frames].fill(Default::default());
            for inner in 0..self.#lanes {
                let lane_samples = self.state.#source.lane(lane * self.#lanes + inner);
                for frame in 0..frames {
                    let mixed = Mix::add(self.state.#output.lane(lane)[frame], #contribution);
                    self.state.#output.lane_mut(lane)[frame] = mixed;
                }
            }
        }
    }
}

fn emit_parameter_merge(fields: &MergeFields) -> TokenStream {
  let MergeFields { lanes, source, output, .. } = fields;
  let contribution = match fields.mode {
    MergeMode::Average => quote!(Mix::scale(value, gain)),
    MergeMode::Sum => quote!(value),
  };
  let gain = gain_of(fields);

  if !fields.inside_another_region {
    return quote! {
        self.state.#output = Default::default();
        #gain
        for lane in 0..self.#lanes {
            let value = self.state.#source[lane];
            self.state.#output = Mix::add(self.state.#output, #contribution);
        }
    };
  }

  quote! {
        {
            #gain
            self.state.#output[lane] = Default::default();
            for inner in 0..self.#lanes {
                let value = self.state.#source[lane * self.#lanes + inner];
                self.state.#output[lane] = Mix::add(self.state.#output[lane], #contribution);
            }
        }
    }
}

/// Events have no sum or average, they are collected: the events of the first lane, then those of the second.
fn emit_event_merge(node: &AnalyzedNode, fields: &MergeFields) -> Result<TokenStream> {
  let MergeFields { lanes, source, output, .. } = fields;
  ensure!(
    fields.mode == MergeMode::Sum,
    "merge node '{}' joins events, which cannot be averaged: use the mode 'sum' to collect them",
    node.id
  );

  if !fields.inside_another_region {
    return Ok(quote! {
        self.state.#output.clear();
        for lane in 0..self.#lanes {
            self.state.#output.extend(self.state.#source[lane].iter().cloned());
        }
    });
  }

  Ok(quote! {
        {
            self.state.#output[lane].clear();
            for inner in 0..self.#lanes {
                self.state.#output[lane].extend(self.state.#source[lane * self.#lanes + inner].iter().cloned());
            }
        }
    })
}

fn gain_of(fields: &MergeFields) -> TokenStream {
  let lanes = &fields.lanes;
  match fields.mode {
    MergeMode::Average => quote!(let gain = 1.0 / self.#lanes as f32;),
    MergeMode::Sum => quote!(),
  }
}

fn emit_unit_call(node: &AnalyzedNode, spec: &UnitSpec) -> Result<TokenStream> {
  let arguments = match &spec.call_style {
    CallStyle::Converter => converter_arguments(node)?,
    CallStyle::Region => bail!("node '{}' is a unit of a region and cannot be called like a unit of a lane", node.id),
    CallStyle::Module => module_arguments(node, &spec.type_path)?,
    CallStyle::ValueOperator { fold } => return emit_value_operator(node, spec, *fold),
  };

  let instance = instance_expression(node);
  Ok(quote!(#instance.process(#arguments);))
}

/// Calls the operator once per sample for an audio signal output, once per block for a
/// parameter output; a parameter input contributes its value to every sample.
fn emit_value_operator(node: &AnalyzedNode, spec: &UnitSpec, fold: bool) -> Result<TokenStream> {
  let function = parse_path(&spec.type_path)?;
  let output = only_output(node)?;
  let per_sample = output.kind == ValueKind::Signal;

  let mut arguments = Vec::new();
  for input in &node.inputs {
    if input.port.arity == Arity::Variadic {
      arguments.extend(input.operands().into_iter().map(|operand| match operand {
        Operand::Cable(connection) => operator_argument(&connection.source, &node.run_domain, per_sample),
        Operand::Value(value) => parameter_or_constant(value.parameter, value.value, &input.port.value_type),
      }));
    } else if let Some(connection) = input.connections.first() {
      arguments.push(operator_argument(&connection.source, &node.run_domain, per_sample));
    } else {
      let value = unconnected_value(input)
        .ok_or_else(|| eyre!("input '{}.{}' is not connected and has no default", node.id, input.port.name))?;
      arguments.push(value);
    }
  }

  let call = if fold {
    let mut values = arguments.into_iter();
    let first = values
      .next()
      .ok_or_else(|| eyre!("operator '{}' has no connections to combine", node.id))?;
    values.fold(first, |left, right| quote!(#function(#left, #right)))
  } else {
    quote!(#function(#(#arguments),*))
  };

  if per_sample {
    let samples = write_expression(output);
    Ok(quote! {
            {
                let out = #samples;
                for frame in 0..frames {
                    out[frame] = #call;
                }
            }
        })
  } else {
    let value = operator_output_place(output);
    Ok(quote!(#value = #call;))
  }
}

/// One input value: the current sample of an audio signal, or a parameter's value.
fn operator_argument(source: &BufferRef, consumer: &Domain, per_sample: bool) -> TokenStream {
  let field = buffer_field(source);
  let lane = lane_index(&source.domain, consumer);
  let lane_scoped = matches!(
        (&source.domain, consumer),
        (Domain::Lanes { .. }, Domain::Lanes { .. })
    );

  match (source.kind, lane_scoped) {
    (ValueKind::Signal, false) if per_sample => quote!(self.state.#field[frame]),
    (ValueKind::Signal, true) if per_sample => quote!(self.state.#field.lane(#lane)[frame]),
    (_, false) => quote!(self.state.#field),
    (_, true) => quote!(self.state.#field[#lane]),
  }
}

/// Where a parameter output's value goes.
fn operator_output_place(output: &BufferRef) -> TokenStream {
  let field = buffer_field(output);
  match output.domain {
    Domain::Mono => quote!(self.state.#field),
    Domain::Lanes { .. } => quote!(self.state.#field[lane]),
  }
}

/// The inputs are read once, like those of any node outside the lanes; every output holds all lanes.
fn emit_region_call(node: &AnalyzedNode) -> Result<TokenStream> {
  let instance = instance_expression(node);
  let inputs = node
    .inputs
    .iter()
    .map(|input| value_argument(node, input))
    .collect::<Result<Vec<_>>>()?;
  let lane_outputs = node.outputs.iter().map(|output| lane_outputs_of_region(node, output));

  Ok(quote!(#instance.process(#(#inputs,)* #(#lane_outputs),*);))
}

/// A region outside of others gets its outputs whole. A region inside another gets the part of every output
/// that belongs to the lane of the outer region it is called for. A signal output is passed as a window of the
/// `LaneBuffer`, so the region looks the same wherever it is.
fn lane_outputs_of_region(node: &AnalyzedNode, output: &BufferRef) -> TokenStream {
  let field = buffer_field(output);
  let own_lanes = lanes_ident(&node.id);

  match (output.kind, node.run_domain == Domain::Mono) {
    (ValueKind::Signal, true) => quote!(&mut self.state.#field.window_mut(0, self.#own_lanes)),
    (ValueKind::Signal, false) => quote!(&mut self.state.#field.window_mut(lane * self.#own_lanes, self.#own_lanes)),
    (_, true) => whole_buffer_mut(output),
    (_, false) => quote!(&mut self.state.#field[lane * self.#own_lanes..(lane + 1) * self.#own_lanes]),
  }
}

fn converter_arguments(node: &AnalyzedNode) -> Result<TokenStream> {
  let input = node.inputs.first().ok_or_else(|| eyre!("node '{}' has no input port", node.id))?;
  let input = value_argument(node, input)?;
  let output = write_expression(only_output(node)?);
  Ok(quote!(#input, #output))
}

/// The input of a converter or region: its cable, else its parameter or default.
fn value_argument(node: &AnalyzedNode, input: &ResolvedInput) -> Result<TokenStream> {
  match input.connections.first() {
    Some(connection) => Ok(read_expression(&connection.source, &node.run_domain)),
    None => unconnected_value(input)
      .ok_or_else(|| eyre!("input '{}.{}' is not connected and has no default", node.id, input.port.name)),
  }
}

fn module_arguments(node: &AnalyzedNode, type_path: &str) -> Result<TokenStream> {
  let unit_type = parse_path(type_path)?;
  let inputs = node
    .inputs
    .iter()
    .map(|input| module_input_argument(input, &node.run_domain));
  let outputs = node.outputs.iter().map(write_expression);

  Ok(quote! {
        &<#unit_type as kahuna_core::KahunaModule>::Inputs::new(#(#inputs),*),
        &mut <#unit_type as kahuna_core::KahunaModule>::Outputs::new(#(#outputs),*)
    })
}

/// A connection, else the parameter, else the default of the patch, else nothing: the module resolves its own default.
/// Modulations are added to the connection or the default, which a modulated input has one of.
fn module_input_argument(input: &ResolvedInput, consumer: &Domain) -> TokenStream {
  if !input.modulations.is_empty() {
    let value = modulated_value(input, consumer);
    return if input.port.arity == Arity::Optional { quote!(Some(#value)) } else { value };
  }
  match (input.connections.first(), unconnected_value(input), input.port.arity) {
    (Some(connection), _, Arity::Optional) => {
      let value = read_expression(&connection.source, consumer);
      quote!(Some(#value))
    }
    (Some(connection), _, _) => read_expression(&connection.source, consumer),
    (None, Some(value), Arity::Optional) => quote!(Some(#value)),
    (None, Some(value), _) => value,
    (None, None, _) => quote!(None),
  }
}

/// `start + offset + scale * source + ..`, limited to the range of the port, with the value of a signal at
/// the start of the block.
fn modulated_value(input: &ResolvedInput, consumer: &Domain) -> TokenStream {
  let start = match (input.connections.first(), unconnected_value(input)) {
    (Some(connection), _) => read_expression(&connection.source, consumer),
    (None, Some(value)) => value,
    (None, None) => unreachable!("a modulated input has a start value, which the analysis checks"),
  };
  let modulations = input.modulations.iter().map(|modulation| modulation_term(modulation, consumer));
  let sum = quote!((#start #(#modulations)*));
  let [minimum, maximum] = input.port.range.map_or([None, None], |range| range.0).map(|bound| bound.map(|bound| bound as f32));
  let raised = match minimum {
    Some(minimum) => quote!(#sum.max(#minimum)),
    None => sum,
  };
  match maximum {
    Some(maximum) => quote!(#raised.min(#maximum)),
    None => raised,
  }
}

fn modulation_term(modulation: &Modulation, consumer: &Domain) -> TokenStream {
  let (offset, scale) = (modulation.offset(), modulation.scale());
  let value = read_expression(&modulation.source, consumer);
  let value = match modulation.source.kind {
    ValueKind::Signal => quote!((#value).first().copied().unwrap_or_default()),
    _ => value,
  };
  if offset == 0.0 {
    quote!(+ (#scale) * #value)
  } else {
    quote!(+ ((#offset) + (#scale) * #value))
  }
}

/// The value of an input without a cable: its parameter, else its default.
fn unconnected_value(input: &ResolvedInput) -> Option<TokenStream> {
  match input.parameter {
    Some(index) => {
      let variable = parameter_ident(index);
      Some(quote!(#variable))
    }
    None => input.default.map(|constant| constant_expression(constant, &input.port.value_type)),
  }
}

fn parameter_or_constant(parameter: Option<usize>, constant: Constant, value_type: &ValueType) -> TokenStream {
  match parameter {
    Some(index) => {
      let variable = parameter_ident(index);
      quote!(#variable)
    }
    None => constant_expression(constant, value_type),
  }
}

fn constant_expression(constant: Constant, value_type: &ValueType) -> TokenStream {
  match constant {
    Constant::Number(number) => quote!(#number),
    Constant::Bool(flag) => quote!(#flag),
    Constant::Choice(choice) => {
      let enum_type = type_tokens(&value_type.path);
      let options = value_type.options.as_ref().expect("the analysis gives choices to enum ports only");
      let variant = variant_ident(&options[choice as usize]);
      quote!(#enum_type::#variant)
    }
  }
}

/// A variant may be named like a keyword, which Rust then writes as `r#name`.
fn variant_ident(name: &str) -> Ident {
  syn::parse_str(name).unwrap_or_else(|_| Ident::new_raw(name, Span::call_site()))
}

/// The paths in the catalog are checked when the libraries are resolved.
fn type_tokens(path: &str) -> TokenStream {
  path.parse().expect("value type paths are valid Rust paths")
}

// ---------------------------------------------------------------------------
// Buffer access expressions
// ---------------------------------------------------------------------------

/// Expression reading `source` from a consumer running in `consumer` domain.
/// Poly buffers are lane-scoped only when the consumer is itself polyphonic.
/// A consumer in a region inside the region of the buffer reads the value of its outer lane.
fn read_expression(source: &BufferRef, consumer: &Domain) -> TokenStream {
  let field = buffer_field(source);
  let lane = lane_index(&source.domain, consumer);
  let lane_scoped = matches!(
        (&source.domain, consumer),
        (Domain::Lanes { .. }, Domain::Lanes { .. })
    );

  match (source.kind, lane_scoped) {
    (ValueKind::Events, false) => quote!(&self.state.#field),
    (ValueKind::Events, true) => quote!(&self.state.#field[#lane]),
    (ValueKind::Signal, false) => quote!(&self.state.#field[..frames]),
    (ValueKind::Signal, true) => quote!(&self.state.#field.lane(#lane)[..frames]),
    (ValueKind::Parameter, false) => quote!(self.state.#field),
    (ValueKind::Parameter, true) => quote!(self.state.#field[#lane]),
    (ValueKind::Number, _) => unreachable!("Number is a port kind, never the kind of a buffer"),
  }
}

fn write_expression(output: &BufferRef) -> TokenStream {
  let field = buffer_field(output);
  let lane_scoped = matches!(output.domain, Domain::Lanes { .. });

  match (output.kind, lane_scoped) {
    (ValueKind::Events, false) => quote!(&mut self.state.#field),
    (ValueKind::Events, true) => quote!(&mut self.state.#field[lane]),
    (ValueKind::Signal, false) => quote!(&mut self.state.#field[..frames]),
    (ValueKind::Signal, true) => quote!(&mut self.state.#field.lane_mut(lane)[..frames]),
    (ValueKind::Parameter, false) => quote!(&mut self.state.#field),
    (ValueKind::Parameter, true) => quote!(&mut self.state.#field[lane]),
    (ValueKind::Number, _) => unreachable!("Number is a port kind, never the kind of a buffer"),
  }
}

fn whole_buffer_mut(output: &BufferRef) -> TokenStream {
  let field = buffer_field(output);
  quote!(&mut self.state.#field)
}

// ---------------------------------------------------------------------------
// Naming and lookup helpers
// ---------------------------------------------------------------------------

/// The local variable of `process` that holds the value of a parameter.
fn parameter_ident(index: usize) -> Ident {
  format_ident!("parameter_{}", index)
}

fn lanes_ident(region_id: &str) -> Ident {
  format_ident!("{}_lanes", rust_name(region_id))
}

/// How many lanes the regions of `path` have together: their lane counts multiplied. `owner` is `self.`
/// where the counts are fields of the patch, and empty where they are variables.
fn lane_count(path: &[String], owner: &TokenStream) -> TokenStream {
  path
    .iter()
    .map(|region| {
      let voices = lanes_ident(region);
      quote!(#owner #voices)
    })
    .reduce(|outer, inner| quote!(#outer * #inner))
    .expect("a domain with lanes is inside of a region")
}

/// The lane of `source` that a node running in `consumer` reads. The lanes of an inner region are numbered
/// `outer * inner_lanes + inner`, so dividing by the lanes inside of the source's region gives the outer lane.
fn lane_index(source: &Domain, consumer: &Domain) -> TokenStream {
  let inside_of_source = &consumer.path()[source.path().len().min(consumer.path().len())..];
  match inside_of_source {
    [] => quote!(lane),
    [only] => {
      let voices = lanes_ident(only);
      quote!(lane / self.#voices)
    }
    several => {
      let lanes = lane_count(several, &quote!(self.));
      quote!(lane / (#lanes))
    }
  }
}

fn buffer_field(buffer: &BufferRef) -> Ident {
  let region_prefix = buffer.domain.innermost_region().filter(|region| *region != buffer.node_id);
  let name = region_prefix
    .into_iter()
    .chain([buffer.node_id.as_str(), buffer.port_name.as_str()])
    .map(rust_name)
    .collect::<Vec<_>>()
    .join("__");

  format_ident!("{}", name)
}

fn instance_ident(node: &AnalyzedNode) -> Ident {
  let name = match node.run_domain.innermost_region() {
    Some(region) => format!("{}__{}", rust_name(region), rust_name(&node.id)),
    None => rust_name(&node.id),
  };

  format_ident!("{}", name)
}

fn instance_expression(node: &AnalyzedNode) -> TokenStream {
  let ident = instance_ident(node);
  match node.run_domain {
    Domain::Mono => quote!(self.#ident),
    Domain::Lanes { .. } => quote!(self.#ident[lane]),
  }
}

fn only_output(node: &AnalyzedNode) -> Result<&BufferRef> {
  node.outputs
    .first()
    .ok_or_else(|| eyre!("node '{}' has no output port", node.id))
}

fn only_connection(node: &AnalyzedNode) -> Result<&Connection> {
  node.inputs
    .first()
    .ok_or_else(|| eyre!("node '{}' has no input port", node.id))
    .and_then(|input| first_connection(node, input))
}

fn first_connection<'node>(node: &'node AnalyzedNode, input: &'node ResolvedInput) -> Result<&'node Connection> {
  input.connections.first().ok_or_else(|| eyre!("node '{}' has no connected input", node.id))
}

/// How the buffer's value type is named in generated code. The library resolver has checked that the path is valid Rust.
fn value_type_path(buffer: &BufferRef) -> syn::Path {
  parse_path(&buffer.value_type.path).expect("the library resolver checks value type paths")
}

fn parse_path(path: &str) -> Result<syn::Path> {
  syn::parse_str(path).wrap_err_with(|| format!("'{path}' is not a valid Rust path"))
}

#[cfg(test)]
mod tests {
  use super::*;
  use kahuna_patch::analysis::analyze;
  use kahuna_patch::catalog::UnitCatalog;
  use crate::compilation_steps::library_resolver::library_resolver::test_support::std_catalog;
  use kahuna_patch::catalog::{PortSpec, StaticCatalog};
  use kahuna_patch::patch_graph::{DefaultValue, PatchGraph};

  const SINE_PATCH: &str = r#"
{
  "nodes": [
    { "id": "midi_in_0", "kind": "interface", "interface": "midi_in" },
    { "id": "poly_0", "kind": "region", "region": "kahuna-std/poly", "lanes": 8, "nodes": [
      { "id": "freq_conv_0", "kind": "converter", "unit": "kahuna-std/to-freq" },
      { "id": "sine_osc_0", "kind": "module", "unit": "kahuna-std/sine" },
      { "id": "gate_conv_0", "kind": "converter", "unit": "kahuna-std/to-gate" },
      { "id": "adsr_0", "kind": "module", "unit": "kahuna-std/adsr" },
      { "id": "mult_0", "kind": "operator", "unit": "kahuna-std/multiply" },
      { "id": "merge_0", "kind": "merge", "mode": "average" }
    ] },
    { "id": "audio_out_0", "kind": "interface", "interface": "audio_out" }
  ],
  "edges": [
    { "from": "midi_in_0.midi_events", "to": "poly_0.midi_events" },
    { "from": "poly_0.out", "to": "freq_conv_0.midi_events" },
    { "from": "freq_conv_0.out", "to": "sine_osc_0.frequency" },
    { "from": "poly_0.out", "to": "gate_conv_0.midi_events" },
    { "from": "gate_conv_0.out", "to": "adsr_0.gate" },
    { "from": "sine_osc_0.out", "to": "mult_0.in[0]" },
    { "from": "adsr_0.envelope", "to": "mult_0.in[1]" },
    { "from": "mult_0.out", "to": "merge_0.in" },
    { "from": "merge_0.out", "to": "audio_out_0.left" },
    { "from": "merge_0.out", "to": "audio_out_0.right" }
  ]
}
"#;

  const UNISON_PATCH: &str = r#"
{
  "nodes": [
    { "id": "unison_0", "kind": "region", "region": "kahuna-std/unison", "lanes": 3, "nodes": [
      { "id": "detune_0", "kind": "operator", "unit": "kahuna-std/scale-offset" },
      { "id": "sine_osc_0", "kind": "module", "unit": "kahuna-std/sine" },
      { "id": "merge_0", "kind": "merge", "mode": "average" }
    ] },
    { "id": "audio_out_0", "kind": "interface", "interface": "audio_out" }
  ],
  "edges": [
    { "from": "unison_0.position", "to": "detune_0.input" },
    { "from": "detune_0.out", "to": "sine_osc_0.frequency" },
    { "from": "sine_osc_0.out", "to": "merge_0.in" },
    { "from": "merge_0.out", "to": "audio_out_0.left" },
    { "from": "merge_0.out", "to": "audio_out_0.right" }
  ]
}
"#;

  /// Analysis and generation in one, as the pipeline runs them.
  fn generate_patch_source(graph: &PatchGraph, catalog: &dyn UnitCatalog) -> Result<String> {
    super::generate_patch_source(&analyze(graph, catalog)?)
  }

  /// Every lane of a poly region has a unison region of three oscillators, detuned by their position.
  const NESTED_PATCH: &str = r#"
{
  "nodes": [
    { "id": "midi_in_0", "kind": "interface", "interface": "midi_in" },
    { "id": "poly_0", "kind": "region", "region": "kahuna-std/poly", "lanes": 4, "nodes": [
      { "id": "freq_conv_0", "kind": "converter", "unit": "kahuna-std/to-freq" },
      { "id": "unison_0", "kind": "region", "region": "kahuna-std/unison", "lanes": 3, "nodes": [
        { "id": "detune_0", "kind": "operator", "unit": "kahuna-std/scale-offset" },
        { "id": "add_0", "kind": "operator", "unit": "kahuna-std/add" },
        { "id": "sine_osc_0", "kind": "module", "unit": "kahuna-std/sine" },
        { "id": "merge_inner_0", "kind": "merge", "mode": "sum" }
      ] },
      { "id": "merge_0", "kind": "merge", "mode": "average" }
    ] },
    { "id": "audio_out_0", "kind": "interface", "interface": "audio_out" }
  ],
  "edges": [
    { "from": "midi_in_0.midi_events", "to": "poly_0.midi_events" },
    { "from": "poly_0.out", "to": "freq_conv_0.midi_events" },
    { "from": "unison_0.position", "to": "detune_0.input" },
    { "from": "freq_conv_0.out", "to": "add_0.in[0]" },
    { "from": "detune_0.out", "to": "add_0.in[1]" },
    { "from": "add_0.out", "to": "sine_osc_0.frequency" },
    { "from": "sine_osc_0.out", "to": "merge_inner_0.in" },
    { "from": "merge_inner_0.out", "to": "merge_0.in" },
    { "from": "merge_0.out", "to": "audio_out_0.left" },
    { "from": "merge_0.out", "to": "audio_out_0.right" }
  ]
}
"#;

  fn region_error_with_std(json: &str) -> String {
    let graph: PatchGraph = json.parse().unwrap();
    format!("{:#}", generate_patch_source(&graph, std_catalog()).unwrap_err())
  }

  fn nested_source() -> String {
    let graph: PatchGraph = NESTED_PATCH.parse().unwrap();
    generate_patch_source(&graph, std_catalog()).unwrap()
  }

  /// The positions of the unison lanes are averaged into one parameter that sets the frequency of an oscillator.
  const PARAMETER_MERGE_PATCH: &str = r#"
{
  "nodes": [
    { "id": "unison_0", "kind": "region", "region": "kahuna-std/unison", "lanes": 3, "nodes": [
      { "id": "merge_0", "kind": "merge", "mode": "average" }
    ] },
    { "id": "sine_osc_0", "kind": "module", "unit": "kahuna-std/sine" },
    { "id": "audio_out_0", "kind": "interface", "interface": "audio_out" }
  ],
  "edges": [
    { "from": "unison_0.position", "to": "merge_0.in" },
    { "from": "merge_0.out", "to": "sine_osc_0.frequency" },
    { "from": "sine_osc_0.out", "to": "audio_out_0.left" },
    { "from": "sine_osc_0.out", "to": "audio_out_0.right" }
  ]
}
"#;

  /// The events of all voices are collected and turned into a frequency.
  const EVENT_MERGE_PATCH: &str = r#"
{
  "nodes": [
    { "id": "midi_in_0", "kind": "interface", "interface": "midi_in" },
    { "id": "poly_0", "kind": "region", "region": "kahuna-std/poly", "lanes": 4, "nodes": [
      { "id": "merge_0", "kind": "merge", "mode": "sum" }
    ] },
    { "id": "freq_conv_0", "kind": "converter", "unit": "kahuna-std/to-freq" },
    { "id": "sine_osc_0", "kind": "module", "unit": "kahuna-std/sine" },
    { "id": "audio_out_0", "kind": "interface", "interface": "audio_out" }
  ],
  "edges": [
    { "from": "midi_in_0.midi_events", "to": "poly_0.midi_events" },
    { "from": "poly_0.out", "to": "merge_0.in" },
    { "from": "merge_0.out", "to": "freq_conv_0.midi_events" },
    { "from": "freq_conv_0.out", "to": "sine_osc_0.frequency" },
    { "from": "sine_osc_0.out", "to": "audio_out_0.left" },
    { "from": "sine_osc_0.out", "to": "audio_out_0.right" }
  ]
}
"#;

  /// Inside every voice the unison positions are averaged into one parameter.
  const NESTED_PARAMETER_MERGE_PATCH: &str = r#"
{
  "nodes": [
    { "id": "midi_in_0", "kind": "interface", "interface": "midi_in" },
    { "id": "poly_0", "kind": "region", "region": "kahuna-std/poly", "lanes": 4, "nodes": [
      { "id": "freq_conv_0", "kind": "converter", "unit": "kahuna-std/to-freq" },
      { "id": "unison_0", "kind": "region", "region": "kahuna-std/unison", "lanes": 3, "nodes": [
        { "id": "merge_inner_0", "kind": "merge", "mode": "average" }
      ] },
      { "id": "add_0", "kind": "operator", "unit": "kahuna-std/add" },
      { "id": "sine_osc_0", "kind": "module", "unit": "kahuna-std/sine" },
      { "id": "merge_0", "kind": "merge", "mode": "average" }
    ] },
    { "id": "audio_out_0", "kind": "interface", "interface": "audio_out" }
  ],
  "edges": [
    { "from": "midi_in_0.midi_events", "to": "poly_0.midi_events" },
    { "from": "poly_0.out", "to": "freq_conv_0.midi_events" },
    { "from": "unison_0.position", "to": "merge_inner_0.in" },
    { "from": "freq_conv_0.out", "to": "add_0.in[0]" },
    { "from": "merge_inner_0.out", "to": "add_0.in[1]" },
    { "from": "add_0.out", "to": "sine_osc_0.frequency" },
    { "from": "sine_osc_0.out", "to": "merge_0.in" },
    { "from": "merge_0.out", "to": "audio_out_0.left" },
    { "from": "merge_0.out", "to": "audio_out_0.right" }
  ]
}
"#;

  fn source_of(json: &str) -> String {
    let graph: PatchGraph = json.parse().unwrap();
    generate_patch_source(&graph, std_catalog()).unwrap()
  }

  #[test]
  fn a_merge_averages_the_parameters_of_the_lanes() {
    let source = source_of(PARAMETER_MERGE_PATCH);

    assert!(contains_code(&source, "merge_0__out: kahuna_std::regions::unison::UnisonPositionValue,"), "{source}");
    assert!(contains_code(&source, "self.state.merge_0__out = Default::default();"), "{source}");
    assert!(contains_code(&source, "let value = self.state.unison_0__position[lane];"), "{source}");
    assert!(contains_code(&source, "self.state.merge_0__out = Mix::add(self.state.merge_0__out, Mix::scale(value, gain));"), "{source}");
  }

  #[test]
  fn a_merge_collects_the_events_of_the_lanes() {
    let source = source_of(EVENT_MERGE_PATCH);

    assert!(contains_code(&source, "self.state.merge_0__out.clear();"), "{source}");
    assert!(contains_code(&source, "self.state.merge_0__out.extend(self.state.poly_0__out[lane].iter().cloned());"), "{source}");
  }

  #[test]
  fn events_cannot_be_averaged() {
    let json = EVENT_MERGE_PATCH.replace(r#""mode": "sum""#, r#""mode": "average""#);

    assert!(region_error_with_std(&json).contains("merge node 'merge_0' joins events, which cannot be averaged"));
  }

  #[test]
  fn a_merge_inside_another_region_combines_parameters_for_every_outer_lane() {
    let source = source_of(NESTED_PARAMETER_MERGE_PATCH);

    assert!(contains_code(&source, "poly_0__merge_inner_0__out: vec![Default::default(); poly_0_lanes],"), "{source}");
    assert!(contains_code(&source, "let value = self.state.unison_0__position[lane * self.unison_0_lanes + inner];"), "{source}");
    assert!(
      contains_code(
        &source,
        "self.state.poly_0__merge_inner_0__out[lane] = Mix::add(self.state.poly_0__merge_inner_0__out[lane], Mix::scale(value, gain));"
      ),
      "{source}"
    );
  }

  #[test]
  fn the_lanes_of_nested_regions_are_multiplied() {
    let source = nested_source();

    assert!(contains_code(&source, "unison_0__position: Vec<kahuna_std::regions::unison::UnisonPositionValue>,"), "{source}");
    assert!(contains_code(&source, "unison_0__position: vec![Default::default(); poly_0_lanes * unison_0_lanes],"), "{source}");
    assert!(contains_code(&source, "unison_0__sine_osc_0: Vec<kahuna_std::modules::sine_osc::SineOsc>,"), "{source}");
    assert!(contains_code(&source, "(0..poly_0_lanes * unison_0_lanes).map(|_| kahuna_std::modules::sine_osc::SineOsc::new(&env)).collect()"), "{source}");
  }

  #[test]
  fn a_region_inside_another_is_created_for_every_lane_of_the_outer_one_and_called_for_each() {
    let source = nested_source();

    assert!(contains_code(&source, "poly_0__unison_0: Vec<kahuna_std::regions::unison::Unison>,"), "{source}");
    assert!(
      contains_code(&source, "(0..poly_0_lanes).map(|_| <kahuna_std::regions::unison::Unison as KahunaRegion>::new(&env, unison_0_lanes)).collect()"),
      "{source}"
    );
    assert!(
      contains_code(
        &source,
        "self.poly_0__unison_0[lane].process(\
           &mut self.state.unison_0__index[lane * self.unison_0_lanes..(lane + 1) * self.unison_0_lanes],"
      ),
      "{source}"
    );
  }

  #[test]
  fn the_nodes_of_the_inner_region_run_for_every_combination_of_lanes() {
    let source = nested_source();

    assert!(contains_code(&source, "for lane in 0..self.poly_0_lanes * self.unison_0_lanes {"), "{source}");
    assert!(
      contains_code(&source, "kahuna_std::value_operators::arithmetic::add(self.state.poly_0__freq_conv_0__out[lane / self.unison_0_lanes],"),
      "{source}"
    );
  }

  #[test]
  fn each_merge_combines_the_lanes_of_its_own_region() {
    let source = nested_source();

    assert!(
      contains_code(&source, "let lane_samples = self.state.unison_0__sine_osc_0__out.lane(lane * self.unison_0_lanes + inner);"),
      "{source}"
    );
    assert!(contains_code(&source, "self.state.poly_0__merge_inner_0__out.lane_mut(lane)[..frames].fill(Default::default());"), "{source}");
    assert!(contains_code(&source, "let lane_samples = self.state.poly_0__merge_inner_0__out.lane(lane);"), "{source}");
  }

  #[test]
  fn a_unison_region_without_inputs_gives_every_lane_its_index_count_and_position() {
    let graph: PatchGraph = UNISON_PATCH.parse().unwrap();
    let source = generate_patch_source(&graph, std_catalog()).unwrap();

    assert!(contains_code(&source, "unison_0: kahuna_std::regions::unison::Unison,"), "{source}");
    assert!(contains_code(&source, "unison_0: <kahuna_std::regions::unison::Unison as KahunaRegion>::new(&env, unison_0_lanes)"), "{source}");
    assert!(
      contains_code(
        &source,
        "self.unison_0.process(&mut self.state.unison_0__index, &mut self.state.unison_0__count, &mut self.state.unison_0__position);"
      ),
      "{source}"
    );
    assert!(
      contains_code(
        &source,
        "self.state.unison_0__detune_0__out[lane] = kahuna_std::value_operators::arithmetic::scale_offset(self.state.unison_0__position[lane],"
      ),
      "{source}"
    );
  }

  #[test]
  fn generates_voice_loop_and_merge() {
    let graph: PatchGraph = SINE_PATCH.parse().unwrap();
    let source = generate_patch_source(&graph, std_catalog()).unwrap();

    assert!(contains_code(&source, "for lane in 0..self.poly_0_lanes"));
    assert!(contains_code(
      &source,
      "out[frame] = kahuna_std::value_operators::arithmetic::multiply(\
         self.state.poly_0__sine_osc_0__out.lane(lane)[frame], \
         self.state.poly_0__adsr_0__envelope.lane(lane)[frame])"
    ), "{source}");
    assert!(contains_code(&source, "self.state.merge_0__out[..frames].fill(Default::default())"));
    assert!(contains_code(&source, "let gain = 1.0 / self.poly_0_lanes as f32"), "{source}");
    assert!(contains_code(
      &source,
      "self.state.merge_0__out[frame] = Mix::add(self.state.merge_0__out[frame], Mix::scale(lane_samples[frame], gain))"
    ), "{source}");
    assert!(contains_code(&source, "self.audio_out_0.process"));
  }

  #[test]
  fn reaches_module_io_through_the_module_trait() {
    let graph: PatchGraph = SINE_PATCH.parse().unwrap();
    let source = generate_patch_source(&graph, std_catalog()).unwrap();

    assert!(contains_code(&source, "<kahuna_std::modules::sine_osc::SineOsc as kahuna_core::KahunaModule>::Inputs::new("));
    assert!(contains_code(&source, "<kahuna_std::modules::sine_osc::SineOsc as kahuna_core::KahunaModule>::Outputs::new("));
  }

  /// prettyplease wraps long lines and then adds trailing commas, so compare without both.
  fn contains_code(source: &str, snippet: &str) -> bool {
    let strip = |text: &str| text.chars().filter(|c| !c.is_whitespace()).collect::<String>().replace(",)", ")");
    strip(source).contains(&strip(snippet))
  }

  /// Ids made of a unit's short name and a number, as the IDE writes them.
  fn with_short_ids(patch: &str) -> String {
    [
      ("freq_conv_0", "to-freq_0"),
      ("gate_conv_0", "to-gate_0"),
      ("sine_osc_0", "sine_0"),
      ("mult_0", "multiply_0"),
    ]
    .iter()
    .fold(patch.to_string(), |patch, (from, to)| patch.replace(from, to))
  }

  #[test]
  fn node_ids_with_hyphens_become_underscored_rust_names() {
    let graph: PatchGraph = with_short_ids(SINE_PATCH).parse().unwrap();

    let source = generate_patch_source(&graph, std_catalog()).unwrap();

    assert!(contains_code(&source, "poly_0__to_freq_0__out"), "{source}");
    assert!(contains_code(&source, "self.state.poly_0__sine_0__out.lane(lane)[frame]"), "{source}");
    assert!(!source.contains("to-freq"), "{source}");
  }

  #[test]
  fn rejects_node_ids_that_are_not_valid_in_generated_code() {
    for id in ["9lives", "-lead", "lead osc", "lead.osc", "lead[0]", ""] {
      let json = SINE_PATCH.replace("\"id\": \"adsr_0\"", &format!("\"id\": \"{id}\""));
      let graph: PatchGraph = json.parse().unwrap();

      let error = generate_patch_source(&graph, std_catalog()).unwrap_err();

      assert!(format!("{error:#}").contains("is not valid"), "'{id}': {error:#}");
    }
  }

  #[test]
  fn rejects_node_ids_that_collide_once_hyphens_are_underscores() {
    let json = SINE_PATCH.replace("mult_0", "mul-t").replace("\"id\": \"merge_0\"", "\"id\": \"mul_t\"");
    let graph: PatchGraph = json.parse().unwrap();

    let error = generate_patch_source(&graph, std_catalog()).unwrap_err();

    assert!(format!("{error:#}").contains("would both become 'mul_t'"), "{error:#}");
  }

  #[test]
  fn rejects_unmerged_poly_output() {
    let json = SINE_PATCH.replace("\"to\": \"merge_0.in\"", "\"to\": \"audio_out_0.left\"");
    let graph: PatchGraph = json.parse().unwrap();

    let error = generate_patch_source(&graph, std_catalog()).unwrap_err();
    assert!(format!("{error:#}").contains("merge"));
  }

  /// A patch where a value operator only sees parameters: the frequency, scaled.
  const PARAMETER_OPERATOR_PATCH: &str = r#"
{
  "nodes": [
    { "id": "midi_in_0", "kind": "interface", "interface": "midi_in" },
    { "id": "poly_0", "kind": "region", "region": "kahuna-std/poly", "lanes": 4, "nodes": [
      { "id": "freq_conv_0", "kind": "converter", "unit": "kahuna-std/to-freq" },
      { "id": "octave_0", "kind": "operator", "unit": "kahuna-std/scale-offset" },
      { "id": "sine_osc_0", "kind": "module", "unit": "kahuna-std/sine" },
      { "id": "merge_0", "kind": "merge", "mode": "sum" }
    ] },
    { "id": "audio_out_0", "kind": "interface", "interface": "audio_out" }
  ],
  "edges": [
    { "from": "midi_in_0.midi_events", "to": "poly_0.midi_events" },
    { "from": "poly_0.out", "to": "freq_conv_0.midi_events" },
    { "from": "freq_conv_0.out", "to": "octave_0.input" },
    { "from": "octave_0.out", "to": "sine_osc_0.frequency" },
    { "from": "sine_osc_0.out", "to": "merge_0.in" },
    { "from": "merge_0.out", "to": "audio_out_0.left" },
    { "from": "merge_0.out", "to": "audio_out_0.right" }
  ]
}
"#;

  #[test]
  fn operator_on_parameters_runs_once_per_block_with_defaults_for_unconnected_inputs() {
    let graph: PatchGraph = PARAMETER_OPERATOR_PATCH.parse().unwrap();
    let source = generate_patch_source(&graph, std_catalog()).unwrap();

    assert!(contains_code(
      &source,
      "self.state.poly_0__octave_0__out[lane] = kahuna_std::value_operators::arithmetic::scale_offset(\
         self.state.poly_0__freq_conv_0__out[lane], 1f32, 0f32);"
    ), "{source}");
    assert!(contains_code(&source, "poly_0__octave_0__out: Vec<f32>"));
    assert!(!source.contains("octave_0: "), "operators have no instance");
  }

  /// The patch with `defaults` added, as the text of the `defaults` section.
  fn with_defaults(patch: &str, defaults: &str) -> String {
    patch.replacen("\"edges\": [", &format!("\"defaults\": {{ {defaults} }},\n  \"edges\": ["), 1)
  }

  fn error_of(json: &str) -> String {
    let graph: PatchGraph = json.parse().unwrap();
    format!("{:#}", generate_patch_source(&graph, std_catalog()).unwrap_err())
  }

  #[test]
  fn a_default_of_the_patch_replaces_the_default_of_a_value_operator() {
    let json = with_defaults(PARAMETER_OPERATOR_PATCH, "\"octave_0.scale\": 2.0, \"octave_0.offset\": 0.5");
    let graph: PatchGraph = json.parse().unwrap();

    let source = generate_patch_source(&graph, std_catalog()).unwrap();

    assert!(contains_code(
      &source,
      "scale_offset(self.state.poly_0__freq_conv_0__out[lane], 2f32, 0.5f32);"
    ), "{source}");
  }

  #[test]
  fn a_default_of_the_patch_replaces_the_default_of_a_module() {
    let json = with_defaults(SINE_PATCH, "\"adsr_0.release\": 1.5");
    let graph: PatchGraph = json.parse().unwrap();

    let source = generate_patch_source(&graph, std_catalog()).unwrap();

    assert!(contains_code(&source, "None, None, None, Some(1.5f32)"), "{source}");
  }

  #[test]
  fn a_default_of_the_patch_stands_in_for_a_required_input() {
    let json = with_defaults(PARAMETER_OPERATOR_PATCH, "\"sine_osc_0.frequency\": 220")
      .replace("{ \"from\": \"octave_0.out\", \"to\": \"sine_osc_0.frequency\" },", "");
    let graph: PatchGraph = json.parse().unwrap();

    let source = generate_patch_source(&graph, std_catalog()).unwrap();

    assert!(contains_code(&source, "Inputs::new(220f32)"), "{source}");
  }

  #[test]
  fn a_default_of_a_boolean_input_is_true_or_false() {
    let json = with_defaults(SINE_PATCH, "\"adsr_0.gate\": true")
      .replace("{ \"from\": \"gate_conv_0.out\", \"to\": \"adsr_0.gate\" },", "");
    let graph: PatchGraph = json.parse().unwrap();

    let source = generate_patch_source(&graph, std_catalog()).unwrap();

    assert!(contains_code(&source, "Inputs::new(true, None, None, None, None)"), "{source}");
  }

  #[test]
  fn a_connection_wins_over_the_default_of_the_patch() {
    let with_default = with_defaults(PARAMETER_OPERATOR_PATCH, "\"sine_osc_0.frequency\": 220, \"octave_0.input\": 1");
    let graph: PatchGraph = with_default.parse().unwrap();
    let plain: PatchGraph = PARAMETER_OPERATOR_PATCH.parse().unwrap();

    assert_eq!(
      generate_patch_source(&graph, std_catalog()).unwrap(),
      generate_patch_source(&plain, std_catalog()).unwrap()
    );
  }

  #[test]
  fn an_input_without_connection_and_default_says_where_a_default_goes() {
    let json = PARAMETER_OPERATOR_PATCH.replace("{ \"from\": \"octave_0.out\", \"to\": \"sine_osc_0.frequency\" },", "");

    assert!(
      error_of(&json).contains("required input 'sine_osc_0.frequency' needs exactly one connection, found 0, or a value in the defaults of the patch"),
      "{}",
      error_of(&json)
    );
  }

  #[test]
  fn rejects_a_default_for_a_node_that_does_not_exist() {
    let json = with_defaults(SINE_PATCH, "\"adsr_1.release\": 1.5");

    assert!(error_of(&json).contains("default 'adsr_1.release' is for the node 'adsr_1', which does not exist"), "{}", error_of(&json));
  }

  #[test]
  fn rejects_a_default_for_a_port_that_does_not_exist() {
    let json = with_defaults(SINE_PATCH, "\"adsr_0.hold\": 1.5");

    assert!(error_of(&json).contains("node 'adsr_0' has no input port 'hold'"), "{}", error_of(&json));
  }

  #[test]
  fn rejects_a_default_for_an_event_input_or_a_node_that_is_not_a_unit() {
    let cases = [
      ("freq_conv_0.midi_events", "only parameters have defaults"),
      ("poly_0.midi_events", "only parameters have defaults"),
      ("audio_out_0.left", "cannot have defaults"),
      ("merge_0.in", "cannot have defaults"),
    ];

    for (key, message) in cases {
      let json = with_defaults(SINE_PATCH, &format!("\"{key}\": 1"));

      assert!(error_of(&json).contains(message), "{key}: {}", error_of(&json));
    }
  }

  #[test]
  fn rejects_a_default_of_the_wrong_type() {
    let for_number = with_defaults(SINE_PATCH, "\"adsr_0.release\": true");
    let for_bool = with_defaults(SINE_PATCH, "\"adsr_0.gate\": 1");

    assert!(error_of(&for_number).contains("default for 'adsr_0.release' must be a number"), "{}", error_of(&for_number));
    assert!(error_of(&for_bool).contains("default for 'adsr_0.gate' must be true or false"), "{}", error_of(&for_bool));
  }

  #[test]
  fn rejects_a_default_for_an_input_with_several_connections() {
    let json = with_defaults(SINE_PATCH, "\"mult_0.in\": 1");

    assert!(error_of(&json).contains("the port takes several connections, name one like 'mult_0.in[0]'"), "{}", error_of(&json));
  }

  #[test]
  fn a_value_at_the_next_index_is_another_operand_of_a_variadic_input() {
    let json = with_defaults(SINE_PATCH, "\"mult_0.in[2]\": 0.25");
    let graph: PatchGraph = json.parse().unwrap();

    let source = generate_patch_source(&graph, std_catalog()).unwrap();

    assert!(contains_code(&source, "0.25f32"));
  }

  #[test]
  fn rejects_a_value_that_leaves_a_gap_in_the_indices() {
    let json = with_defaults(SINE_PATCH, "\"mult_0.in[3]\": 1");

    assert!(error_of(&json).contains("indices of 'mult_0.in' must be contiguous"), "{}", error_of(&json));
  }

  #[test]
  fn rejects_an_index_for_an_input_with_one_connection() {
    let json = with_defaults(SINE_PATCH, "\"adsr_0.release[0]\": 1");

    assert!(error_of(&json).contains("input 'adsr_0.release' is not indexed"), "{}", error_of(&json));
  }

  fn with_edges(patch: &str, edges: &str) -> String {
    patch.replacen("\"edges\": [", &format!("\"edges\": [\n    {edges},"), 1)
  }

  #[test]
  fn a_modulation_is_added_to_the_connection_of_the_port() {
    let json = with_edges(SINE_PATCH, "{ \"from\": \"adsr_0.envelope\", \"to\": \"sine_osc_0.frequency\", \"low\": 0, \"high\": 100 }");
    let graph: PatchGraph = json.parse().unwrap();

    let source = generate_patch_source(&graph, std_catalog()).unwrap();

    assert!(contains_code(
      &source,
      "(self.state.poly_0__freq_conv_0__out[lane] + (100f32) * (&self.state.poly_0__adsr_0__envelope.lane(lane)[..frames]).first().copied().unwrap_or_default()).max(0f32).min(20000f32)"
    ), "{source}");
  }

  #[test]
  fn a_modulation_starts_from_the_default_of_the_patch_and_adds_up() {
    let json = with_defaults(
      &with_edges(
        SINE_PATCH,
        "{ \"from\": \"freq_conv_0.out\", \"to\": \"adsr_0.attack\", \"low\": 0, \"high\": 20 },
    { \"from\": \"freq_conv_0.out\", \"to\": \"adsr_0.attack\", \"low\": 0, \"high\": -10000 }",
      ),
      "\"adsr_0.attack\": 0.5",
    );
    let graph: PatchGraph = json.parse().unwrap();

    let source = generate_patch_source(&graph, std_catalog()).unwrap();

    assert!(contains_code(
      &source,
      "Some((0.5f32 + (0.001f32) * self.state.poly_0__freq_conv_0__out[lane] + (-0.5f32) * self.state.poly_0__freq_conv_0__out[lane]).max(0f32))"
    ), "{source}");
  }

  #[test]
  fn rejects_a_modulation_without_a_value_to_start_from() {
    let json = with_edges(SINE_PATCH, "{ \"from\": \"freq_conv_0.out\", \"to\": \"adsr_0.attack\", \"low\": 0, \"high\": 1 }");

    assert!(
      error_of(&json).contains("'adsr_0.attack' is modulated but has no value to start from"),
      "{}",
      error_of(&json)
    );
  }

  #[test]
  fn rejects_a_modulation_of_a_port_that_is_not_an_f32_parameter_of_a_module() {
    for target in ["adsr_0.gate", "mult_0.in[0]"] {
      let json = with_edges(SINE_PATCH, &format!("{{ \"from\": \"freq_conv_0.out\", \"to\": \"{target}\", \"low\": 0, \"high\": 1 }}"));

      assert!(error_of(&json).contains("cannot be modulated"), "{target}: {}", error_of(&json));
    }
  }

  #[test]
  fn rejects_a_modulation_by_events() {
    let json = with_defaults(
      &with_edges(SINE_PATCH, "{ \"from\": \"poly_0.out\", \"to\": \"adsr_0.attack\", \"low\": 0, \"high\": 1 }"),
      "\"adsr_0.attack\": 0.5",
    );

    assert!(error_of(&json).contains("cannot modulate 'adsr_0.attack'"), "{}", error_of(&json));
  }

  #[test]
  fn a_signal_still_cannot_feed_a_parameter_without_an_amount() {
    let json = with_edges(SINE_PATCH, "{ \"from\": \"sine_osc_0.out\", \"to\": \"adsr_0.attack\" }");

    assert!(error_of(&json).contains("type mismatch on 'adsr_0.attack'"), "{}", error_of(&json));
  }

  #[test]
  fn rejects_too_few_connections_to_a_variadic_input() {
    let json = SINE_PATCH.replace("{ \"from\": \"adsr_0.envelope\", \"to\": \"mult_0.in[1]\" },", "");
    let graph: PatchGraph = json.parse().unwrap();

    let error = generate_patch_source(&graph, std_catalog()).unwrap_err();
    assert!(format!("{error:#}").contains("needs at least 2 connections"), "{error:#}");
  }

  #[test]
  fn rejects_nodes_whose_kind_does_not_match_the_unit() {
    let json = SINE_PATCH.replace("\"kind\": \"operator\"", "\"kind\": \"module\"");
    let graph: PatchGraph = json.parse().unwrap();

    let error = generate_patch_source(&graph, std_catalog()).unwrap_err();
    assert!(format!("{error:#}").contains("wrong kind for unit 'kahuna-std/multiply'"), "{error:#}");
  }

  #[test]
  fn rejects_cycles() {
    let json = r#"
{
  "nodes": [
    { "id": "a", "kind": "operator", "unit": "kahuna-std/multiply" },
    { "id": "b", "kind": "operator", "unit": "kahuna-std/multiply" }
  ],
  "edges": [
    { "from": "a.out", "to": "b.in[0]" },
    { "from": "b.out", "to": "a.in[0]" }
  ]
}
"#;
    let graph: PatchGraph = json.parse().unwrap();

    let error = generate_patch_source(&graph, std_catalog()).unwrap_err();
    assert!(format!("{error:#}").contains("cycle"));
  }

  /// A type of the test library; `name` is what ports are matched by, and the alias is how generated code names it.
  fn lib_type(name: &str, alias: &str) -> ValueType {
    ValueType::new(name, &format!("lib::{alias}"))
  }

  fn port(name: &str, kind: ValueKind, value_type: ValueType, arity: Arity) -> PortSpec {
    PortSpec { name: name.to_string(), kind, value_type, arity, min_connections: 0, default: None, unit_default: None, range: None }
  }

  fn unit(type_path: &str, call_style: CallStyle, inputs: Vec<PortSpec>, outputs: Vec<PortSpec>) -> UnitSpec {
    UnitSpec { short_name: String::new(), type_path: type_path.to_string(), call_style, inputs, outputs, range_rule: None }
  }

  /// Types a library can define: parameters of `Color` and `Shade`, signals of `Frame`, events of `Note`.
  ///
  /// A knob produces a number and converters turn it into a `Color` or a `Shade`; a lane takes an optional
  /// `Color`. `frames` produces a signal of `Frame`, which `to-mono` turns into audio. `to-notes` makes
  /// events of `Note` from MIDI and `note-lane` plays them. `midi-color` makes a `Color` from MIDI and
  /// `midi-frames` a signal of `Frame`.
  fn custom_type_catalog() -> StaticCatalog {
    let required = Arity::Required;
    let f32 = ValueType::f32;
    StaticCatalog::new([
      ("lib/knob".to_string(), unit("lib::Knob", CallStyle::Module, vec![], vec![port("value", ValueKind::Parameter, f32(), required)])),
      (
        "lib/to-color".to_string(),
        unit(
          "lib::ToColor",
          CallStyle::Converter,
          vec![port("input", ValueKind::Parameter, f32(), required)],
          vec![port("out", ValueKind::Parameter, lib_type("Color", "ToColorOutValue"), required)],
        ),
      ),
      (
        "lib/to-shade".to_string(),
        unit(
          "lib::ToShade",
          CallStyle::Converter,
          vec![port("input", ValueKind::Parameter, f32(), required)],
          vec![port("out", ValueKind::Parameter, lib_type("Shade", "ToShadeOutValue"), required)],
        ),
      ),
      (
        "lib/midi-color".to_string(),
        unit(
          "lib::MidiColor",
          CallStyle::Converter,
          vec![port("input", ValueKind::Events, ValueType::midi_event(), required)],
          vec![port("out", ValueKind::Parameter, lib_type("Color", "MidiColorOutValue"), required)],
        ),
      ),
      (
        "lib/voice".to_string(),
        unit(
          "lib::Voice",
          CallStyle::Module,
          vec![port("color", ValueKind::Parameter, lib_type("Color", "VoiceColorValue"), Arity::Optional)],
          vec![port("out", ValueKind::Signal, f32(), required)],
        ),
      ),
      (
        "lib/poly".to_string(),
        unit(
          "lib::Poly",
          CallStyle::Region,
          vec![port("midi_events", ValueKind::Events, ValueType::midi_event(), required)],
          vec![port("out", ValueKind::Events, ValueType::midi_event(), required)],
        ),
      ),
      (
        "lib/spread".to_string(),
        unit(
          "lib::Spread",
          CallStyle::Region,
          vec![port("width", ValueKind::Parameter, f32(), required)],
          vec![port("position", ValueKind::Parameter, f32(), required), port("tone", ValueKind::Signal, f32(), required)],
        ),
      ),
      (
        "lib/frames".to_string(),
        unit("lib::Frames", CallStyle::Module, vec![], vec![port("out", ValueKind::Signal, lib_type("Frame", "FramesOutValue"), required)]),
      ),
      (
        "lib/midi-frames".to_string(),
        unit(
          "lib::MidiFrames",
          CallStyle::Module,
          vec![port("input", ValueKind::Events, ValueType::midi_event(), required)],
          vec![port("out", ValueKind::Signal, lib_type("Frame", "MidiFramesOutValue"), required)],
        ),
      ),
      (
        "lib/to-mono".to_string(),
        unit(
          "lib::ToMono",
          CallStyle::Module,
          vec![port("input", ValueKind::Signal, lib_type("Frame", "ToMonoInputValue"), required)],
          vec![port("out", ValueKind::Signal, f32(), required)],
        ),
      ),
      (
        "lib/to-notes".to_string(),
        unit(
          "lib::ToNotes",
          CallStyle::Converter,
          vec![port("input", ValueKind::Events, ValueType::midi_event(), required)],
          vec![port("out", ValueKind::Events, lib_type("Note", "ToNotesOutValue"), required)],
        ),
      ),
      (
        "lib/note-voice".to_string(),
        unit(
          "lib::NoteVoice",
          CallStyle::Module,
          vec![port("notes", ValueKind::Events, lib_type("Note", "NoteVoiceNotesValue"), required)],
          vec![port("out", ValueKind::Signal, f32(), required)],
        ),
      ),
    ])
  }

  fn custom_type_patch(converter: &str) -> PatchGraph {
    format!(
      r#"
{{
  "nodes": [
    {{ "id": "knob_0", "kind": "module", "unit": "lib/knob" }},
    {{ "id": "convert_0", "kind": "converter", "unit": "{converter}" }},
    {{ "id": "voice_0", "kind": "module", "unit": "lib/voice" }},
    {{ "id": "audio_out_0", "kind": "interface", "interface": "audio_out" }}
  ],
  "edges": [
    {{ "from": "knob_0.value", "to": "convert_0.input" }},
    {{ "from": "convert_0.out", "to": "voice_0.color" }},
    {{ "from": "voice_0.out", "to": "audio_out_0.left" }},
    {{ "from": "voice_0.out", "to": "audio_out_0.right" }}
  ]
}}
"#
    )
    .parse()
    .unwrap()
  }

  fn generate(json: &str) -> eyre::Result<String> {
    let graph: PatchGraph = json.parse().unwrap();
    generate_patch_source(&graph, &custom_type_catalog())
  }

  #[test]
  fn a_parameter_of_a_custom_type_is_a_buffer_of_that_type_that_starts_with_its_default() {
    let source = generate_patch_source(&custom_type_patch("lib/to-color"), &custom_type_catalog()).unwrap();

    assert!(contains_code(&source, "convert_0__out: lib::ToColorOutValue"), "{source}");
    assert!(contains_code(&source, "convert_0__out: Default::default()"), "{source}");
    assert!(contains_code(&source, "Inputs::new(Some(self.state.convert_0__out))"), "{source}");
  }

  #[test]
  fn a_parameter_input_of_a_converter_takes_a_value_instead_of_a_cable() {
    let mut graph = custom_type_patch("lib/to-color");
    graph.edges.retain(|edge| edge.to.node != "convert_0");
    graph.defaults.insert("convert_0.input".to_string(), DefaultValue::Number(3.into()));

    let source = generate_patch_source(&graph, &custom_type_catalog()).unwrap();

    assert!(contains_code(&source, "process(3f32, &mut self.state.convert_0__out)"), "{source}");
  }

  #[test]
  fn an_unconnected_optional_parameter_is_none() {
    let json = r#"
{
  "nodes": [
    { "id": "voice_0", "kind": "module", "unit": "lib/voice" },
    { "id": "audio_out_0", "kind": "interface", "interface": "audio_out" }
  ],
  "edges": [
    { "from": "voice_0.out", "to": "audio_out_0.left" },
    { "from": "voice_0.out", "to": "audio_out_0.right" }
  ]
}
"#;

    let source = generate(json).unwrap();

    assert!(contains_code(&source, "Inputs::new(None)"), "{source}");
  }

  #[test]
  fn rejects_a_parameter_fed_by_another_type() {
    let error = generate_patch_source(&custom_type_patch("lib/to-shade"), &custom_type_catalog()).unwrap_err();

    let message = format!("{error:#}");
    assert!(message.contains("type mismatch on 'voice_0.color'"), "{message}");
    assert!(message.contains("expected Parameter of Color, but 'convert_0.out' provides Parameter of Shade"), "{message}");
  }

  #[test]
  fn rejects_a_parameter_of_a_custom_type_fed_by_a_number() {
    let json = r#"
{
  "nodes": [
    { "id": "knob_0", "kind": "module", "unit": "lib/knob" },
    { "id": "voice_0", "kind": "module", "unit": "lib/voice" },
    { "id": "audio_out_0", "kind": "interface", "interface": "audio_out" }
  ],
  "edges": [
    { "from": "knob_0.value", "to": "voice_0.color" },
    { "from": "voice_0.out", "to": "audio_out_0.left" },
    { "from": "voice_0.out", "to": "audio_out_0.right" }
  ]
}
"#;

    let error = generate(json).unwrap_err();

    assert!(format!("{error:#}").contains("expected Parameter of Color, but 'knob_0.value' provides Parameter of f32"), "{error:#}");
  }

  #[test]
  fn a_signal_of_a_custom_type_is_a_buffer_of_that_type_that_starts_with_its_default() {
    let json = r#"
{
  "nodes": [
    { "id": "frames_0", "kind": "module", "unit": "lib/frames" },
    { "id": "to_mono_0", "kind": "module", "unit": "lib/to-mono" },
    { "id": "audio_out_0", "kind": "interface", "interface": "audio_out" }
  ],
  "edges": [
    { "from": "frames_0.out", "to": "to_mono_0.input" },
    { "from": "to_mono_0.out", "to": "audio_out_0.left" },
    { "from": "to_mono_0.out", "to": "audio_out_0.right" }
  ]
}
"#;

    let source = generate(json).unwrap();

    assert!(contains_code(&source, "frames_0__out: Vec<lib::FramesOutValue>"), "{source}");
    assert!(contains_code(&source, "frames_0__out: vec![Default::default(); max_buffer_size]"), "{source}");
    assert!(contains_code(&source, "Inputs::new(&self.state.frames_0__out[..frames])"), "{source}");
  }

  #[test]
  fn rejects_a_signal_of_a_custom_type_where_audio_is_expected() {
    let json = r#"
{
  "nodes": [
    { "id": "frames_0", "kind": "module", "unit": "lib/frames" },
    { "id": "audio_out_0", "kind": "interface", "interface": "audio_out" }
  ],
  "edges": [
    { "from": "frames_0.out", "to": "audio_out_0.left" },
    { "from": "frames_0.out", "to": "audio_out_0.right" }
  ]
}
"#;

    let error = generate(json).unwrap_err();

    assert!(format!("{error:#}").contains("expected Signal of f32, but 'frames_0.out' provides Signal of Frame"), "{error:#}");
  }

  const NOTES_PATCH: &str = r#"
{
  "nodes": [
    { "id": "midi_in_0", "kind": "interface", "interface": "midi_in" },
    { "id": "to_notes_0", "kind": "converter", "unit": "lib/to-notes" },
    { "id": "note_voice_0", "kind": "module", "unit": "lib/note-voice" },
    { "id": "audio_out_0", "kind": "interface", "interface": "audio_out" }
  ],
  "edges": [
    { "from": "midi_in_0.midi_events", "to": "to_notes_0.input" },
    { "from": "to_notes_0.out", "to": "note_voice_0.notes" },
    { "from": "note_voice_0.out", "to": "audio_out_0.left" },
    { "from": "note_voice_0.out", "to": "audio_out_0.right" }
  ]
}
"#;

  #[test]
  fn events_of_a_custom_type_are_a_vec_of_that_type() {
    let source = generate(NOTES_PATCH).unwrap();

    assert!(contains_code(&source, "to_notes_0__out: Vec<lib::ToNotesOutValue>"), "{source}");
    assert!(contains_code(&source, "to_notes_0__out: Vec::with_capacity(kahuna_core::patch::EVENT_CAPACITY)"), "{source}");
    assert!(contains_code(&source, "Inputs::new(&self.state.to_notes_0__out)"), "{source}");
  }

  #[test]
  fn rejects_midi_where_events_of_a_custom_type_are_expected() {
    let json = r#"
{
  "nodes": [
    { "id": "midi_in_0", "kind": "interface", "interface": "midi_in" },
    { "id": "note_voice_0", "kind": "module", "unit": "lib/note-voice" },
    { "id": "audio_out_0", "kind": "interface", "interface": "audio_out" }
  ],
  "edges": [
    { "from": "midi_in_0.midi_events", "to": "note_voice_0.notes" },
    { "from": "note_voice_0.out", "to": "audio_out_0.left" },
    { "from": "note_voice_0.out", "to": "audio_out_0.right" }
  ]
}
"#;

    let error = generate(json).unwrap_err();

    assert!(
      format!("{error:#}").contains("expected Events of Note, but 'midi_in_0.midi_events' provides Events of MidiEvent"),
      "{error:#}"
    );
  }

  #[test]
  fn in_a_poly_region_a_parameter_of_a_custom_type_has_one_value_per_voice() {
    let json = r#"
{
  "nodes": [
    { "id": "midi_in_0", "kind": "interface", "interface": "midi_in" },
    { "id": "poly_0", "kind": "region", "region": "lib/poly", "lanes": 4, "nodes": [
      { "id": "midi_color_0", "kind": "converter", "unit": "lib/midi-color" },
      { "id": "voice_0", "kind": "module", "unit": "lib/voice" },
      { "id": "merge_0", "kind": "merge", "mode": "sum" }
    ] },
    { "id": "audio_out_0", "kind": "interface", "interface": "audio_out" }
  ],
  "edges": [
    { "from": "midi_in_0.midi_events", "to": "poly_0.midi_events" },
    { "from": "poly_0.out", "to": "midi_color_0.input" },
    { "from": "midi_color_0.out", "to": "voice_0.color" },
    { "from": "voice_0.out", "to": "merge_0.in" },
    { "from": "merge_0.out", "to": "audio_out_0.left" },
    { "from": "merge_0.out", "to": "audio_out_0.right" }
  ]
}
"#;

    let source = generate(json).unwrap();

    assert!(contains_code(&source, "poly_0__midi_color_0__out: Vec<lib::MidiColorOutValue>"), "{source}");
    assert!(contains_code(&source, "poly_0__midi_color_0__out: vec![Default::default(); poly_0_lanes]"), "{source}");
    assert!(contains_code(&source, "Inputs::new(Some(self.state.poly_0__midi_color_0__out[lane]))"), "{source}");
  }

  const FRAMES_MERGE_PATCH: &str = r#"
{
  "nodes": [
    { "id": "midi_in_0", "kind": "interface", "interface": "midi_in" },
    { "id": "poly_0", "kind": "region", "region": "lib/poly", "lanes": 4, "nodes": [
      { "id": "midi_frames_0", "kind": "module", "unit": "lib/midi-frames" },
      { "id": "merge_0", "kind": "merge", "mode": "sum" }
    ] },
    { "id": "to_mono_0", "kind": "module", "unit": "lib/to-mono" },
    { "id": "audio_out_0", "kind": "interface", "interface": "audio_out" }
  ],
  "edges": [
    { "from": "midi_in_0.midi_events", "to": "poly_0.midi_events" },
    { "from": "poly_0.out", "to": "midi_frames_0.input" },
    { "from": "midi_frames_0.out", "to": "merge_0.in" },
    { "from": "merge_0.out", "to": "to_mono_0.input" },
    { "from": "to_mono_0.out", "to": "audio_out_0.left" },
    { "from": "to_mono_0.out", "to": "audio_out_0.right" }
  ]
}
"#;

  #[test]
  fn a_merge_takes_the_type_of_the_signal_it_merges() {
    let source = generate(FRAMES_MERGE_PATCH).unwrap();

    assert!(contains_code(&source, "merge_0__out: Vec<lib::MidiFramesOutValue>"), "{source}");
    assert!(contains_code(&source, "self.state.merge_0__out[..frames].fill(Default::default())"), "{source}");
    assert!(
      contains_code(&source, "self.state.merge_0__out[frame] = Mix::add(self.state.merge_0__out[frame], lane_samples[frame])"),
      "{source}"
    );
  }

  #[test]
  fn the_output_of_a_merge_only_fits_ports_of_the_merged_type() {
    let json = r#"
{
  "nodes": [
    { "id": "midi_in_0", "kind": "interface", "interface": "midi_in" },
    { "id": "poly_0", "kind": "region", "region": "lib/poly", "lanes": 4, "nodes": [
      { "id": "midi_frames_0", "kind": "module", "unit": "lib/midi-frames" },
      { "id": "merge_0", "kind": "merge", "mode": "sum" }
    ] },
    { "id": "audio_out_0", "kind": "interface", "interface": "audio_out" }
  ],
  "edges": [
    { "from": "midi_in_0.midi_events", "to": "poly_0.midi_events" },
    { "from": "poly_0.out", "to": "midi_frames_0.input" },
    { "from": "midi_frames_0.out", "to": "merge_0.in" },
    { "from": "merge_0.out", "to": "audio_out_0.left" },
    { "from": "merge_0.out", "to": "audio_out_0.right" }
  ]
}
"#;

    let error = generate(json).unwrap_err();

    assert!(
      format!("{error:#}").contains("expected Signal of f32, but 'merge_0.out' provides Signal of Frame"),
      "{error:#}"
    );
  }

  #[test]
  fn what_a_merge_provides_is_of_the_kind_and_type_of_what_it_merges() {
    let json = r#"
{
  "nodes": [
    { "id": "midi_in_0", "kind": "interface", "interface": "midi_in" },
    { "id": "poly_0", "kind": "region", "region": "lib/poly", "lanes": 4, "nodes": [
      { "id": "midi_color_0", "kind": "converter", "unit": "lib/midi-color" },
      { "id": "merge_0", "kind": "merge", "mode": "sum" }
    ] },
    { "id": "audio_out_0", "kind": "interface", "interface": "audio_out" }
  ],
  "edges": [
    { "from": "midi_in_0.midi_events", "to": "poly_0.midi_events" },
    { "from": "poly_0.out", "to": "midi_color_0.input" },
    { "from": "midi_color_0.out", "to": "merge_0.in" },
    { "from": "merge_0.out", "to": "audio_out_0.left" },
    { "from": "merge_0.out", "to": "audio_out_0.right" }
  ]
}
"#;

    let error = generate(json).unwrap_err();

    assert!(
      format!("{error:#}").contains("expected Signal of f32, but 'merge_0.out' provides Parameter of Color"),
      "{error:#}"
    );
  }

  /// A knob outside the region feeds a converter inside it, which only has this one input.
  #[test]
  fn what_comes_into_a_region_from_outside_reaches_every_lane() {
    let json = r#"
{
  "nodes": [
    { "id": "midi_in_0", "kind": "interface", "interface": "midi_in" },
    { "id": "knob_0", "kind": "module", "unit": "lib/knob" },
    { "id": "poly_0", "kind": "region", "region": "lib/poly", "lanes": 4, "nodes": [
      { "id": "convert_0", "kind": "converter", "unit": "lib/to-color" },
      { "id": "voice_0", "kind": "module", "unit": "lib/voice" },
      { "id": "merge_0", "kind": "merge", "mode": "sum" }
    ] },
    { "id": "audio_out_0", "kind": "interface", "interface": "audio_out" }
  ],
  "edges": [
    { "from": "midi_in_0.midi_events", "to": "poly_0.midi_events" },
    { "from": "knob_0.value", "to": "convert_0.input" },
    { "from": "convert_0.out", "to": "voice_0.color" },
    { "from": "voice_0.out", "to": "merge_0.in" },
    { "from": "merge_0.out", "to": "audio_out_0.left" },
    { "from": "merge_0.out", "to": "audio_out_0.right" }
  ]
}
"#;

    let source = generate(json).unwrap();

    assert!(contains_code(&source, "poly_0__convert_0: Vec<lib::ToColor>"), "{source}");
    assert!(
      contains_code(&source, "self.poly_0__convert_0[lane].process(self.state.knob_0__value, &mut self.state.poly_0__convert_0__out[lane])"),
      "{source}"
    );
  }

  fn region_error(json: &str) -> String {
    format!("{:#}", generate(json).unwrap_err())
  }

  #[test]
  fn rejects_what_reads_the_lanes_of_a_region_inside_without_a_merge_of_it() {
    let json = NESTED_PATCH.replace(r#""to": "merge_0.in""#, r#""to": "merge_0.in" }, { "from": "sine_osc_0.out", "to": "gain_0.in[1]""#);
    let json = json.replace(
      r#"{ "id": "merge_0", "kind": "merge", "mode": "average" }"#,
      r#"{ "id": "gain_0", "kind": "operator", "unit": "kahuna-std/multiply" }, { "id": "merge_0", "kind": "merge", "mode": "average" }"#,
    );

    assert!(region_error_with_std(&json).contains("node 'gain_0' in region 'poly_0' reads the lanes of region 'unison_0'"));
  }

  #[test]
  fn rejects_a_merge_that_is_fed_by_the_lanes_of_a_region_inside_its_own() {
    let json = NESTED_PATCH.replace(r#"{ "from": "merge_inner_0.out", "to": "merge_0.in" }"#, r#"{ "from": "sine_osc_0.out", "to": "merge_0.in" }"#);

    assert!(region_error_with_std(&json).contains("merge node 'merge_0' needs input from the region 'poly_0' it is in"));
  }

  /// A region with a signal output inside a poly region, and a merge for each region.
  const NESTED_SIGNAL_OUTPUT_PATCH: &str = r#"
{
  "nodes": [
    { "id": "midi_in_0", "kind": "interface", "interface": "midi_in" },
    { "id": "knob_0", "kind": "module", "unit": "lib/knob" },
    { "id": "outer_0", "kind": "region", "region": "lib/poly", "lanes": 2, "nodes": [
      { "id": "spread_0", "kind": "region", "region": "lib/spread", "lanes": 3, "nodes": [
        { "id": "merge_inner_0", "kind": "merge", "mode": "sum" }
      ] },
      { "id": "merge_0", "kind": "merge", "mode": "average" }
    ] },
    { "id": "audio_out_0", "kind": "interface", "interface": "audio_out" }
  ],
  "edges": [
    { "from": "midi_in_0.midi_events", "to": "outer_0.midi_events" },
    { "from": "knob_0.value", "to": "spread_0.width" },
    { "from": "spread_0.tone", "to": "merge_inner_0.in" },
    { "from": "merge_inner_0.out", "to": "merge_0.in" },
    { "from": "merge_0.out", "to": "audio_out_0.left" },
    { "from": "merge_0.out", "to": "audio_out_0.right" }
  ]
}
"#;

  #[test]
  fn a_region_inside_another_gets_the_window_of_its_signal_output_for_every_outer_lane() {
    let source = generate(NESTED_SIGNAL_OUTPUT_PATCH).unwrap();

    assert!(contains_code(&source, "spread_0__tone: LaneBuffer<f32>,"), "{source}");
    assert!(contains_code(&source, "spread_0__tone: LaneBuffer::new(outer_0_lanes * spread_0_lanes, max_buffer_size),"), "{source}");
    assert!(
      contains_code(&source, "&mut self.state.spread_0__tone.window_mut(lane * self.spread_0_lanes, self.spread_0_lanes)"),
      "{source}"
    );
    assert!(contains_code(&source, "self.state.spread_0__tone.lane(lane * self.spread_0_lanes + inner)"), "{source}");
  }

  #[test]
  fn rejects_a_merge_outside_of_any_region() {
    let json = r#"
{
  "nodes": [
    { "id": "merge_0", "kind": "merge", "mode": "sum" }
  ]
}
"#;

    assert!(region_error(json).contains("merge node 'merge_0' is outside of any region"));
  }

  #[test]
  fn audio_in_writes_both_channels_and_midi_out_reads_the_events() {
    let json = r#"{
  "nodes": [
    { "id": "midi_in_0", "kind": "interface", "interface": "midi_in" },
    { "id": "midi_out_0", "kind": "interface", "interface": "midi_out" },
    { "id": "audio_in_0", "kind": "interface", "interface": "audio_in" },
    { "id": "audio_out_0", "kind": "interface", "interface": "audio_out" }
  ],
  "edges": [
    { "from": "midi_in_0.midi_events", "to": "midi_out_0.midi_events" },
    { "from": "audio_in_0.left", "to": "audio_out_0.left" },
    { "from": "audio_in_0.left", "to": "audio_out_0.right" }
  ]
}"#;

    let source = generate(json).unwrap();

    assert!(source.contains("factory.create_audio_in()"), "{source}");
    assert!(source.contains("factory.create_midi_out()"), "{source}");
    assert!(source.contains("&mut self.state.audio_in_0__right[..frames]"), "{source}");
    assert!(source.contains("self.midi_out_0.process(&self.state.midi_in_0__midi_events)"), "{source}");
  }

  #[test]
  fn rejects_an_interface_inside_a_region() {
    let json = r#"
{
  "nodes": [
    { "id": "midi_in_0", "kind": "interface", "interface": "midi_in" },
    { "id": "poly_0", "kind": "region", "region": "lib/poly", "lanes": 2, "nodes": [
      { "id": "audio_out_0", "kind": "interface", "interface": "audio_out" }
    ] }
  ],
  "edges": [
    { "from": "midi_in_0.midi_events", "to": "poly_0.midi_events" }
  ]
}
"#;

    assert!(region_error(json).contains("interface 'audio_out_0' cannot be inside region 'poly_0'"));
  }

  #[test]
  fn rejects_a_node_that_reads_the_voices_of_another_region() {
    let json = r#"
{
  "nodes": [
    { "id": "midi_in_0", "kind": "interface", "interface": "midi_in" },
    { "id": "poly_0", "kind": "region", "region": "lib/poly", "lanes": 2, "nodes": [] },
    { "id": "poly_1", "kind": "region", "region": "lib/poly", "lanes": 2, "nodes": [
      { "id": "convert_0", "kind": "converter", "unit": "lib/midi-color" }
    ] }
  ],
  "edges": [
    { "from": "midi_in_0.midi_events", "to": "poly_0.midi_events" },
    { "from": "midi_in_0.midi_events", "to": "poly_1.midi_events" },
    { "from": "poly_0.out", "to": "convert_0.input" }
  ]
}
"#;

    assert!(region_error(json).contains("node 'convert_0' in region 'poly_1' reads the lanes of region 'poly_0'"));
  }

  #[test]
  fn rejects_a_merge_that_is_fed_from_outside_of_its_region() {
    let json = r#"
{
  "nodes": [
    { "id": "midi_in_0", "kind": "interface", "interface": "midi_in" },
    { "id": "knob_0", "kind": "module", "unit": "lib/knob" },
    { "id": "poly_0", "kind": "region", "region": "lib/poly", "lanes": 2, "nodes": [
      { "id": "merge_0", "kind": "merge", "mode": "sum" }
    ] }
  ],
  "edges": [
    { "from": "midi_in_0.midi_events", "to": "poly_0.midi_events" },
    { "from": "knob_0.value", "to": "merge_0.in" }
  ]
}
"#;

    assert!(region_error(json).contains("merge node 'merge_0' needs input from the region 'poly_0' it is in"));
  }

  #[test]
  fn rejects_ids_that_are_used_inside_and_outside_of_a_region() {
    let json = SINE_PATCH.replace("\"id\": \"adsr_0\"", "\"id\": \"audio_out_0\"");
    let graph: PatchGraph = json.parse().unwrap();

    let error = generate_patch_source(&graph, std_catalog()).unwrap_err();

    assert!(format!("{error:#}").contains("duplicate node id 'audio_out_0'"), "{error:#}");
  }

  fn region_patch(region: &str, lanes: usize) -> String {
    format!(
      r#"{{ "nodes": [
  {{ "id": "midi_in_0", "kind": "interface", "interface": "midi_in" }},
  {{ "id": "region_0", "kind": "region", "region": "{region}", "lanes": {lanes}, "nodes": [] }}
], "edges": [ {{ "from": "midi_in_0.midi_events", "to": "region_0.midi_events" }} ] }}"#
    )
  }

  #[test]
  fn rejects_regions_without_lanes() {
    assert!(region_error(&region_patch("lib/poly", 0)).contains("region 'region_0' needs at least one lane"));
  }

  #[test]
  fn rejects_a_region_that_is_not_in_the_catalog() {
    assert!(region_error(&region_patch("lib/unison", 4)).contains("region 'region_0' uses unknown unit 'lib/unison'"));
  }

  #[test]
  fn rejects_a_unit_that_is_not_a_region_as_a_region() {
    assert!(region_error(&region_patch("lib/knob", 4)).contains("region 'region_0' uses the unit 'lib/knob', which is a module and not a region"));
  }

  #[test]
  fn rejects_a_region_as_a_module() {
    let json = r#"{ "nodes": [ { "id": "poly_0", "kind": "module", "unit": "lib/poly" } ] }"#;

    assert!(region_error(json).contains("node 'poly_0' has the wrong kind for unit 'lib/poly', which is a region"));
  }

  const SPREAD_PATCH: &str = r#"
{
  "nodes": [
    { "id": "knob_0", "kind": "module", "unit": "lib/knob" },
    { "id": "spread_0", "kind": "region", "region": "lib/spread", "lanes": 3, "nodes": [
      { "id": "voice_0", "kind": "module", "unit": "lib/voice" },
      { "id": "merge_0", "kind": "merge", "mode": "sum" }
    ] },
    { "id": "audio_out_0", "kind": "interface", "interface": "audio_out" }
  ],
  "edges": [
    { "from": "knob_0.value", "to": "spread_0.width" },
    { "from": "voice_0.out", "to": "merge_0.in" },
    { "from": "merge_0.out", "to": "audio_out_0.left" },
    { "from": "merge_0.out", "to": "audio_out_0.right" }
  ]
}
"#;

  #[test]
  fn a_region_of_the_library_gets_its_inputs_and_fills_the_lanes_of_its_outputs() {
    let source = generate(SPREAD_PATCH).unwrap();

    assert!(contains_code(&source, "spread_0: lib::Spread,"), "{source}");
    assert!(contains_code(&source, "spread_0: <lib::Spread as KahunaRegion>::new(&env, spread_0_lanes)"), "{source}");
    assert!(contains_code(&source, "spread_0__position: Vec<f32>"), "{source}");
    assert!(contains_code(&source, "spread_0__tone: LaneBuffer<f32>"), "{source}");
    assert!(
      contains_code(
        &source,
        "self.spread_0.process(self.state.knob_0__value, &mut self.state.spread_0__position, &mut self.state.spread_0__tone.window_mut(0, self.spread_0_lanes));"
      ),
      "{source}"
    );
  }

  #[test]
  fn the_nodes_of_a_region_of_the_library_run_once_per_lane() {
    let source = generate(SPREAD_PATCH).unwrap();

    assert!(contains_code(&source, "for lane in 0..self.spread_0_lanes"), "{source}");
    assert!(contains_code(&source, "spread_0__voice_0: Vec<lib::Voice>"), "{source}");
  }

  #[test]
  fn a_region_needs_all_its_inputs() {
    let json = SPREAD_PATCH.replace("{ \"from\": \"knob_0.value\", \"to\": \"spread_0.width\" },", "");

    assert!(region_error(&json).contains("required input 'spread_0.width' needs exactly one connection, found 0"));
  }
}
