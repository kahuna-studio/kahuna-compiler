//! Turns an analyzed patch into the schedule of an engine.

use std::collections::HashMap;
use std::ops::Range;

use eyre::{bail, ensure, eyre, Result, WrapErr};
use kahuna_core::dynamic::{Choices, Call, Combine, DynamicUnit, Source, UnitDescription, UnitRegistry, Wire, WireType};
use kahuna_core::io_nodes::IoNodeFactory;
use kahuna_core::parameters::{ParameterValue, PatchParameters};
use kahuna_core::{MidiEvent, ModuleEnv, PortDirection, PortSpecification, StreamKind, ValueType};
use kahuna_patch::analysis::{Operand, AnalyzedNode, AnalyzedPatch, Behavior, BufferRef, Constant, Domain, MergeMode, ResolvedInput};
use kahuna_patch::catalog::{Arity, CallStyle, ValueKind};

use crate::layout::{Layout, NodeKey, NodeSlots, Role};
use crate::schedule::{Instance, ParameterWire, Schedule, Takeover};
use crate::step::{LaneCall, MergeStep, Modulation, Runner, Step, Term, UnitStep};

/// Goes through the nodes in the order they run, which is also the order their units are created in.
/// Nodes that `previous` has get no new instances: the schedule takes them over from the one `previous`
/// describes.
pub(crate) fn plan(
    patch: &AnalyzedPatch,
    registry: &UnitRegistry,
    env: ModuleEnv,
    factory: &dyn IoNodeFactory,
    previous: &Layout,
    parameters: PatchParameters,
) -> Result<(Schedule, Layout)> {
    let mut planner = Planner {
        registry,
        env,
        factory,
        previous,
        region_lanes: patch.regions().into_iter().map(|region| (region.id, region.lanes)).collect(),
        output_wires: HashMap::new(),
        wires: Vec::new(),
        instances: Vec::new(),
        steps: Vec::new(),
        parameters,
        parameter_wires: Vec::new(),
        takeover: Takeover::default(),
        layout: Layout::new(),
    };
    for node in &patch.nodes {
        planner.add_node(node).wrap_err_with(|| format!("while planning node '{}'", node.id))?;
    }
    Ok(planner.finish())
}

struct Planner<'a> {
    registry: &'a UnitRegistry,
    env: ModuleEnv,
    factory: &'a dyn IoNodeFactory,
    previous: &'a Layout,
    region_lanes: HashMap<String, usize>,
    /// The wire of every output port, by node id and port name.
    output_wires: HashMap<(&'a str, &'a str), usize>,
    wires: Vec<Wire>,
    instances: Vec<Instance>,
    steps: Vec<Step>,
    parameters: PatchParameters,
    parameter_wires: Vec<ParameterWire>,
    takeover: Takeover,
    layout: Layout,
}

/// A unit of the registry, as the planner needs it for any kind of unit.
struct Unit<'a> {
    inputs: Vec<InputPort>,
    /// Name and wire type per output port.
    outputs: Vec<(&'a str, WireType)>,
    factory: UnitFactory,
}

enum UnitFactory {
    Unit(fn(&ModuleEnv) -> Box<dyn DynamicUnit>),
    /// With the number of lanes of the region.
    Region(fn(&ModuleEnv, usize) -> Box<dyn DynamicUnit>, usize),
    Operator(fn(Call<'_>)),
}

struct InputPort {
    name: &'static str,
    value_type: ValueType,
    /// `None` for the operand of a value operator, which is a signal or a parameter.
    kind: Option<StreamKind>,
    /// Ports of an enum type only.
    choices: Option<Choices>,
}

/// Where one entry of the sources of a call comes from.
enum Feed<'a> {
    Unconnected,
    Output(&'a BufferRef),
    /// A wire with one lane that holds the parameter or the default of the port.
    Value(usize),
    Modulated(ModulatedFeed<'a>),
}

/// A wire with one lane per lane of the node, which is computed before every call.
struct ModulatedFeed<'a> {
    wire: usize,
    start: Box<Feed<'a>>,
    modulations: &'a [kahuna_patch::analysis::Modulation],
    /// The range of the port, to which the modulated value is limited.
    limits: [Option<f32>; 2],
}

impl<'a> Planner<'a> {
    fn add_node(&mut self, node: &'a AnalyzedNode) -> Result<()> {
        match &node.behavior {
            Behavior::MidiIn => self.add_midi_in(node),
            Behavior::MidiOut => self.add_midi_out(node),
            Behavior::AudioIn => self.add_audio_in(node),
            Behavior::AudioOut => self.add_audio_out(node),
            Behavior::Merge { mode } => self.add_merge(node, *mode),
            Behavior::Region { .. } | Behavior::Unit { .. } => self.add_unit(node),
        }
    }

    fn add_midi_in(&mut self, node: &'a AnalyzedNode) -> Result<()> {
        let output = self.add_output(only_output(node)?, WireType::events::<MidiEvent>());
        let factory = self.factory;
        let instance = self.add_io_instance(node, Role::MidiIn, || Instance::MidiIn(factory.create_midi_in()));
        self.steps.push(Step::MidiIn { instance, output });
        Ok(())
    }

    fn add_midi_out(&mut self, node: &'a AnalyzedNode) -> Result<()> {
        let source = only_source(node)?;
        let input = self.output_wire(source)?;
        self.ensure_type(input, ValueType::of::<MidiEvent>(), Some(StreamKind::Event), "midi_events")?;
        let factory = self.factory;
        let instance = self.add_io_instance(node, Role::MidiOut, || Instance::MidiOut(factory.create_midi_out()));
        self.steps.push(Step::MidiOut { instance, input });
        Ok(())
    }

    /// The wires of the two channels follow each other, which the step relies on.
    fn add_audio_in(&mut self, node: &'a AnalyzedNode) -> Result<()> {
        let [left, right] = node.outputs.as_slice() else { bail!("node '{}' does not have two output ports", node.id) };
        let left = self.add_output(left, WireType::mixed_signal::<f32>());
        self.add_output(right, WireType::mixed_signal::<f32>());
        let factory = self.factory;
        let instance = self.add_io_instance(node, Role::AudioIn, || Instance::AudioIn(factory.create_audio_in()));
        self.steps.push(Step::AudioIn { instance, left });
        Ok(())
    }

    fn add_audio_out(&mut self, node: &'a AnalyzedNode) -> Result<()> {
        let [left, right] = node.inputs.as_slice() else { bail!("node '{}' does not have two input ports", node.id) };
        let left = self.channel_wire(node, left, "left")?;
        let right = self.channel_wire(node, right, "right")?;
        let factory = self.factory;
        let instance = self.add_io_instance(node, Role::AudioOut, || Instance::AudioOut(factory.create_audio_out()));
        self.steps.push(Step::AudioOut { instance, left, right });
        Ok(())
    }

    fn channel_wire(&mut self, node: &AnalyzedNode, input: &ResolvedInput, port: &str) -> Result<usize> {
        let connection = input.connections.first().ok_or_else(|| eyre!("node '{}' has no connected input '{port}'", node.id))?;
        let wire = self.output_wire(&connection.source)?;
        self.ensure_type(wire, ValueType::of::<f32>(), Some(StreamKind::Signal), port)?;
        Ok(wire)
    }

    fn add_merge(&mut self, node: &'a AnalyzedNode, mode: MergeMode) -> Result<()> {
        let source = only_source(node)?;
        let region = source.domain.innermost_region().ok_or_else(|| eyre!("the merge is not fed by a region"))?;
        ensure!(
            source.kind != ValueKind::Events || mode == MergeMode::Sum,
            "merge node '{}' joins events, which cannot be averaged: use the mode 'sum' to collect them",
            node.id
        );
        let region_lanes = self.region_lanes[region];
        let source_wire = self.output_wire(source)?;
        let wire_type = self.wires[source_wire].wire_type();
        let merge = wire_type.merge().ok_or_else(|| {
            eyre!("merge node '{}' cannot combine values of {}, which does not implement Mix", node.id, source.value_type.name)
        })?;
        let output = only_output(node)?;
        let outer_lanes = self.lane_count(&output.domain);
        let output = self.add_output(output, wire_type);
        let combine = match mode {
            MergeMode::Average => Combine::Average,
            MergeMode::Sum => Combine::Sum,
        };
        self.steps.push(Step::Merge(MergeStep { merge, combine, source: source_wire, output, region_lanes, outer_lanes }));
        Ok(())
    }

    fn add_unit(&mut self, node: &'a AnalyzedNode) -> Result<()> {
        let unit = self.find_unit(node)?;
        // Constants and modulated values are wires too, and come before the outputs of the node.
        let feeds = self.add_feeds(node, &unit.inputs)?;

        let first_output = self.wires.len();
        for (buffer, (_, wire_type)) in node.outputs.iter().zip(&unit.outputs) {
            self.add_output(buffer, *wire_type);
        }
        let outputs = first_output..self.wires.len();

        let run_lanes = self.lane_count(&node.run_domain);
        let calls = (0..run_lanes)
            .map(|lane| {
                let lanes = match unit.factory {
                    UnitFactory::Region(_, own_lanes) => lane * own_lanes..(lane + 1) * own_lanes,
                    UnitFactory::Unit(_) | UnitFactory::Operator(_) => lane..lane + 1,
                };
                self.lane_call(&feeds, lane, run_lanes, lanes)
            })
            .collect::<Result<Vec<_>>>()?;
        let env = self.env;
        let runner = match unit.factory {
            UnitFactory::Unit(create) => {
                Runner::Instances(self.add_unit_instances(node, run_lanes, outputs.clone(), || create(&env))?)
            }
            UnitFactory::Region(create, own_lanes) => {
                Runner::Instances(self.add_unit_instances(node, run_lanes, outputs.clone(), || create(&env, own_lanes))?)
            }
            UnitFactory::Operator(run) => Runner::Operator(run),
        };

        self.steps.push(Step::Unit(UnitStep { runner, calls, outputs }));
        Ok(())
    }

    /// The instances of a module, converter or region, one per lane it runs in. A node that stays also
    /// keeps its output wires, since a unit need not write an output that did not change.
    fn add_unit_instances(
        &mut self,
        node: &AnalyzedNode,
        count: usize,
        outputs: Range<usize>,
        create: impl Fn() -> Box<dyn DynamicUnit>,
    ) -> Result<usize> {
        let unit = node.unit.clone().ok_or_else(|| eyre!("node '{}' has no unit", node.id))?;
        let key = self.node_key(node, Role::Unit(unit));
        Ok(self.add_instances(key, count, outputs, || Instance::Unit(create())))
    }

    fn add_io_instance(&mut self, node: &AnalyzedNode, role: Role, create: impl Fn() -> Instance) -> usize {
        let key = self.node_key(node, role);
        self.add_instances(key, 1, 0..0, create)
    }

    /// Adds the slots of a node, filled with new instances unless the previous schedule has the node.
    /// Returns the first slot.
    fn add_instances(&mut self, key: NodeKey, count: usize, outputs: Range<usize>, create: impl Fn() -> Instance) -> usize {
        let first = self.instances.len();
        let instances = first..first + count;
        match self.previous.get(&key) {
            Some(kept) => {
                self.takeover.instances.extend(kept.instances.clone().zip(instances.clone()));
                self.takeover.wires.extend(kept.outputs.clone().zip(outputs.clone()));
                self.instances.extend(instances.clone().map(|_| Instance::Vacant));
            }
            None => self.instances.extend(instances.clone().map(|_| create())),
        }
        self.layout.insert(key, NodeSlots { instances, outputs });
        first
    }

    fn node_key(&self, node: &AnalyzedNode, role: Role) -> NodeKey {
        let own_lanes = match &node.behavior {
            Behavior::Region { lanes, .. } => Some((node.id.clone(), *lanes)),
            _ => None,
        };
        let regions = node
            .run_domain
            .path()
            .iter()
            .map(|region| (region.clone(), self.region_lanes[region]))
            .chain(own_lanes)
            .collect();
        NodeKey { id: node.id.clone(), role, regions }
    }

    fn finish(mut self) -> (Schedule, Layout) {
        let removed_outputs = self
            .previous
            .iter()
            .filter(|(key, _)| matches!(key.role, Role::AudioOut | Role::MidiOut) && !self.layout.contains_key(key))
            .map(|(_, slots)| slots.instances.start);
        self.takeover.removed_outputs.extend(removed_outputs);
        let schedule = Schedule {
            wires: self.wires,
            instances: self.instances,
            steps: self.steps,
            parameters: self.parameters,
            parameter_wires: self.parameter_wires,
            takeover: self.takeover,
        };
        (schedule, self.layout)
    }

    /// Looks the unit of a node up and checks that the registry agrees with the analysis on what it is.
    fn find_unit(&self, node: &'a AnalyzedNode) -> Result<Unit<'a>> {
        let name = node.unit.as_deref().ok_or_else(|| eyre!("node '{}' has no unit", node.id))?;
        let description = self.registry.find(name).ok_or_else(|| eyre!("unit '{name}' is not part of this host"))?;

        let unit = match (&node.behavior, description) {
            (Behavior::Unit { spec }, UnitDescription::Unit { ports, choices, outputs, create })
                if matches!(spec.call_style, CallStyle::Module | CallStyle::Converter) =>
            {
                unit_with_ports(ports, choices, outputs, UnitFactory::Unit(*create))
            }
            (Behavior::Region { lanes, .. }, UnitDescription::Region { ports, choices, outputs, create }) => {
                unit_with_ports(ports, choices, outputs, UnitFactory::Region(*create, *lanes))
            }
            (Behavior::Unit { spec }, UnitDescription::Operator { inputs, signal, parameter, run })
                if matches!(spec.call_style, CallStyle::ValueOperator { .. }) =>
            {
                let output = only_output(node)?;
                let wire_type = if output.kind == ValueKind::Signal { *signal } else { *parameter };
                Unit {
                    inputs: inputs
                        .iter()
                        .map(|(name, value_type)| InputPort { name, value_type: *value_type, kind: None, choices: None })
                        .collect(),
                    outputs: vec![(output.port_name.as_str(), wire_type)],
                    factory: UnitFactory::Operator(*run),
                }
            }
            _ => bail!("unit '{name}' of this host is not the kind of unit the catalog says it is"),
        };

        let same_inputs = unit.inputs.iter().map(|port| port.name).eq(node.inputs.iter().map(|input| input.port.name.as_str()));
        let same_outputs = unit.outputs.iter().map(|(name, _)| *name).eq(node.outputs.iter().map(|output| output.port_name.as_str()));
        ensure!(same_inputs && same_outputs, "this host and the catalog disagree on the ports of unit '{name}'");
        Ok(unit)
    }

    /// One feed per entry of the sources of a call: one per input port, or one per connection of a
    /// folded operator.
    fn add_feeds(&mut self, node: &'a AnalyzedNode, ports: &[InputPort]) -> Result<Vec<Feed<'a>>> {
        let mut feeds = Vec::new();
        for (input, port) in node.inputs.iter().zip(ports) {
            ensure!(
                input.port.arity != Arity::Variadic || is_folded_operator(&node.behavior),
                "input '{}' takes a list of values, which the engine does not support",
                port.name
            );
            for connection in &input.connections {
                let wire = self.output_wire(&connection.source)?;
                self.ensure_type(wire, port.value_type, port.kind, port.name)?;
            }

            if input.port.arity == Arity::Variadic {
                for operand in input.operands() {
                    feeds.push(match operand {
                        Operand::Cable(connection) => Feed::Output(&connection.source),
                        Operand::Value(value) => Feed::Value(self.add_value(Some(value.value), value.parameter, port)?.ok_or_else(
                            || eyre!("input '{}' has no value", port.name),
                        )?),
                    });
                }
            } else if !input.modulations.is_empty() {
                feeds.push(self.add_modulated_feed(node, input, port)?);
            } else if let Some(connection) = input.connections.first() {
                feeds.push(Feed::Output(&connection.source));
            } else {
                let value = self.add_value(input.default, input.parameter, port)?;
                feeds.push(value.map_or(Feed::Unconnected, Feed::Value));
            }
        }
        Ok(feeds)
    }

    fn add_modulated_feed(&mut self, node: &'a AnalyzedNode, input: &'a ResolvedInput, port: &InputPort) -> Result<Feed<'a>> {
        ensure!(
            port.kind == Some(StreamKind::Parameter) && port.value_type.matches(&ValueType::of::<f32>()),
            "input '{}' cannot be modulated: it is not an f32 parameter",
            port.name
        );
        let start = match input.connections.first() {
            Some(connection) => Feed::Output(&connection.source),
            None => match self.add_value(input.default, input.parameter, port)? {
                Some(wire) => Feed::Value(wire),
                None => bail!("input '{}' is modulated but has no value to start from", port.name),
            },
        };
        for modulation in &input.modulations {
            let wire = self.output_wire(&modulation.source)?;
            self.ensure_type(wire, ValueType::of::<f32>(), None, port.name)?;
        }
        let wire = self.add_wire(WireType::parameter::<f32>(), self.lane_count(&node.run_domain));
        let limits = input.port.range.map_or([None, None], |range| range.0).map(|bound| bound.map(|bound| bound as f32));
        Ok(Feed::Modulated(ModulatedFeed { wire, start: Box::new(start), modulations: &input.modulations, limits }))
    }

    /// The call for the lane `lane` of a node that runs in `run_lanes` lanes.
    fn lane_call(&self, feeds: &[Feed], lane: usize, run_lanes: usize, lanes: Range<usize>) -> Result<LaneCall> {
        let mut modulations = Vec::new();
        let sources = feeds
            .iter()
            .map(|feed| match feed {
                Feed::Modulated(modulated) => {
                    let target = Source { wire: modulated.wire, lane };
                    let start = self
                        .source_of(&modulated.start, lane, run_lanes)?
                        .ok_or_else(|| eyre!("a modulated input has no value to start from"))?;
                    let terms = modulated
                        .modulations
                        .iter()
                        .map(|modulation| {
                            let source = self.source_in_lane(&modulation.source, lane, run_lanes)?;
                            Ok(Term { offset: modulation.offset(), scale: modulation.scale(), source })
                        })
                        .collect::<Result<Vec<_>>>()?;
                    let [minimum, maximum] = modulated.limits;
                    modulations.push(Modulation { target, start, terms, minimum, maximum });
                    Ok(Some(target))
                }
                other => self.source_of(other, lane, run_lanes),
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(LaneCall { sources, lanes, modulations })
    }

    /// The source of a feed that is not computed.
    fn source_of(&self, feed: &Feed, lane: usize, run_lanes: usize) -> Result<Option<Source>> {
        match feed {
            Feed::Unconnected => Ok(None),
            Feed::Output(buffer) => self.source_in_lane(buffer, lane, run_lanes).map(Some),
            Feed::Value(wire) => Ok(Some(Source { wire: *wire, lane: 0 })),
            Feed::Modulated(_) => bail!("a modulated value cannot be the start of another one"),
        }
    }

    /// The lane of `buffer` that lane `lane` of a node with `run_lanes` lanes reads. A node reads buffers of
    /// its own regions or of outer ones, and the lanes of nested regions lie next to each other, so every
    /// lane of the buffer serves a run of consecutive lanes of the node.
    fn source_in_lane(&self, buffer: &BufferRef, lane: usize, run_lanes: usize) -> Result<Source> {
        let wire = self.output_wire(buffer)?;
        Ok(Source { wire, lane: lane / (run_lanes / self.lane_count(&buffer.domain)) })
    }

    /// The wire of an input, or of one of its indices, without a cable: of its parameter, else of its
    /// default, else none.
    fn add_value(&mut self, default: Option<Constant>, parameter: Option<usize>, port: &InputPort) -> Result<Option<usize>> {
        let constant = match parameter {
            Some(index) => Some(match self.parameters.value(index) {
                ParameterValue::Number(number) => Constant::Number(number),
                ParameterValue::Toggle(flag) => Constant::Bool(flag),
                ParameterValue::Choice { choice } => Constant::Choice(choice),
            }),
            None => default,
        };
        let Some(constant) = constant else { return Ok(None) };
        let wire = self.add_constant(constant, port)?;
        if let Some(index) = parameter {
            self.parameter_wires.push(ParameterWire { wire, index, choices: port.choices });
        }
        Ok(Some(wire))
    }

    fn add_constant(&mut self, constant: Constant, port: &InputPort) -> Result<usize> {
        let (wire_type, value_type) = match (constant, port.choices) {
            (Constant::Number(_), _) => (WireType::parameter::<f32>(), ValueType::of::<f32>()),
            (Constant::Bool(_), _) => (WireType::parameter::<bool>(), ValueType::of::<bool>()),
            (Constant::Choice(_), Some(choices)) => (choices.wire_type, choices.wire_type.value_type),
            (Constant::Choice(_), None) => bail!("input '{}' is not of an enum type in this host", port.name),
        };
        ensure!(port.value_type.matches(&value_type), "the default of input '{}' has the wrong type", port.name);
        let wire = self.add_wire(wire_type, 1);
        match constant {
            Constant::Number(number) => self.wires[wire].parameters_mut::<f32>()[0] = number,
            Constant::Bool(flag) => self.wires[wire].parameters_mut::<bool>()[0] = flag,
            Constant::Choice(choice) => {
                if let Some(choices) = port.choices {
                    choices.write(&mut self.wires[wire], choice);
                }
            }
        }
        Ok(wire)
    }

    fn add_output(&mut self, buffer: &'a BufferRef, wire_type: WireType) -> usize {
        let wire = self.add_wire(wire_type, self.lane_count(&buffer.domain));
        self.output_wires.insert((&buffer.node_id, &buffer.port_name), wire);
        wire
    }

    fn add_wire(&mut self, wire_type: WireType, lanes: usize) -> usize {
        self.wires.push(wire_type.create(lanes, self.env.max_buffer_size));
        self.wires.len() - 1
    }

    fn output_wire(&self, buffer: &BufferRef) -> Result<usize> {
        self.output_wires
            .get(&(buffer.node_id.as_str(), buffer.port_name.as_str()))
            .copied()
            .ok_or_else(|| eyre!("'{}.{}' has not run yet", buffer.node_id, buffer.port_name))
    }

    /// The analysis compares types by name; this compares the types themselves.
    fn ensure_type(&self, wire: usize, value_type: ValueType, kind: Option<StreamKind>, port: &str) -> Result<()> {
        let provided = self.wires[wire].wire_type();
        let kind_fits = match kind {
            Some(kind) => provided.kind == kind,
            None => provided.kind != StreamKind::Event,
        };
        ensure!(
            kind_fits && provided.value_type.matches(&value_type),
            "type mismatch on input '{port}': it is connected to a {:?} of {}",
            provided.kind,
            (provided.value_type.canonical_path)()
        );
        Ok(())
    }

    fn lane_count(&self, domain: &Domain) -> usize {
        domain.path().iter().map(|region| self.region_lanes[region]).product()
    }
}

fn unit_with_ports<'a>(
    ports: &'static [PortSpecification],
    choices: &[Option<Choices>],
    outputs: &[WireType],
    factory: UnitFactory,
) -> Unit<'a> {
    let ports_of = |direction: PortDirection| ports.iter().filter(move |port| port.direction == direction);
    Unit {
        inputs: ports_of(PortDirection::Input)
            .zip(choices.iter().copied())
            .map(|(port, choices)| InputPort { name: port.name, value_type: port.value_type, kind: Some(port.stream_kind), choices })
            .collect(),
        outputs: ports_of(PortDirection::Output).map(|port| port.name).zip(outputs.iter().copied()).collect(),
        factory,
    }
}

fn is_folded_operator(behavior: &Behavior) -> bool {
    matches!(behavior, Behavior::Unit { spec } if matches!(spec.call_style, CallStyle::ValueOperator { fold: true }))
}

fn only_output(node: &AnalyzedNode) -> Result<&BufferRef> {
    node.outputs.first().ok_or_else(|| eyre!("node '{}' has no output port", node.id))
}

fn only_source(node: &AnalyzedNode) -> Result<&BufferRef> {
    node.inputs
        .first()
        .and_then(|input| input.connections.first())
        .map(|connection| &connection.source)
        .ok_or_else(|| eyre!("node '{}' has no connected input", node.id))
}
