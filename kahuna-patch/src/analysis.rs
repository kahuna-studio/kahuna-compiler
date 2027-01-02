use std::collections::{HashMap, HashSet};
use crate::catalog::{Arity, CallStyle, PortSpec, UnitCatalog, UnitSpec, ValueKind, ValueRange, ValueType};
use crate::diagnostics::{EdgeLocation, Diagnostic, DiagnosticCode, Diagnostics, Severity};
use crate::parameters::{analyze_parameters, AnalyzedParameter};
use crate::patch_graph::{DefaultValue, Edge, InterfaceKind, Node, PatchGraph, PlacedNode, PortRef};
use crate::ranges::{derive_ranges, range_warnings, PortRanges};

pub use crate::catalog::Constant;
pub use crate::patch_graph::MergeMode;

/// Where a buffer or a node lives: once for the whole patch, or once per lane of the regions it is in.
/// `path` lists those regions, the outermost first. The lanes of nested regions lie next to each other:
/// lane `outer * inner_lanes + inner` of the inner region.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Domain {
  Mono,
  Lanes { path: Vec<String> },
}

impl Domain {
  /// The domain of what is inside the regions of `path`; outside of all regions for an empty path.
  pub fn of_path(path: &[String]) -> Domain {
    if path.is_empty() {
      Domain::Mono
    } else {
      Domain::Lanes { path: path.to_vec() }
    }
  }

  pub fn path(&self) -> &[String] {
    match self {
      Domain::Mono => &[],
      Domain::Lanes { path } => path,
    }
  }

  /// The region whose lanes this is: the innermost one.
  pub fn innermost_region(&self) -> Option<&str> {
    self.path().last().map(String::as_str)
  }

  /// Whether a buffer of this domain can be read from `consumer`: it holds the values of the regions
  /// the consumer is in or of some of the outer ones, and every inner lane reads the value of its outer lane.
  pub fn can_be_read_from(&self, consumer: &[String]) -> bool {
    consumer.starts_with(self.path())
  }
}

#[derive(Debug, Clone)]
pub enum Behavior {
  MidiIn,
  MidiOut,
  AudioIn,
  AudioOut,
  /// A region of the library, e.g. `kahuna-std/poly`: runs once and gives each lane its own values.
  Region { spec: UnitSpec, lanes: usize },
  Unit { spec: UnitSpec },
  Merge { mode: MergeMode },
}

/// One output port of a node, which owns exactly one buffer in the generated state.
#[derive(Debug, Clone)]
pub struct BufferRef {
  pub node_id: String,
  pub port_name: String,
  pub kind: ValueKind,
  pub value_type: ValueType,
  pub domain: Domain,
}

#[derive(Debug, Clone)]
pub struct Connection {
  pub index: Option<usize>,
  pub source: BufferRef,
}

/// An edge with `low` and `high`: its source, mapped from its range onto `low` to `high`, is added to the
/// value of the port.
#[derive(Debug, Clone)]
pub struct Modulation {
  pub source: BufferRef,
  pub low: f32,
  pub high: f32,
  /// The values of the source, which `low` and `high` stand for; derived once all nodes are analysed.
  pub source_range: [f32; 2],
}

impl Modulation {
  /// The modulation adds `offset + scale * source`.
  pub fn offset(&self) -> f32 {
    self.low - self.source_range[0] * self.scale()
  }

  pub fn scale(&self) -> f32 {
    let [smallest, largest] = self.source_range;
    (self.high - self.low) / (largest - smallest)
  }
}

#[derive(Debug, Clone)]
pub struct ResolvedInput {
  pub port: PortSpec,
  /// The edges that feed the port as they are.
  pub connections: Vec<Connection>,
  /// The edges that modulate the port. The value to start from is a connection, else `default`.
  pub modulations: Vec<Modulation>,
  /// Without a connection: the value from the `defaults` of the patch, else the default of a value
  /// operator's port. `None` for a module's port that is left to the module's own default.
  pub default: Option<Constant>,
  /// Without a connection: the index in `AnalyzedPatch::parameters` of the parameter that takes the place
  /// of `default` when the patch runs.
  pub parameter: Option<usize>,
  /// The inputs that take several connections only: the indices that have a value instead of a cable,
  /// in the order of the indices.
  pub values: Vec<IndexedValue>,
}

/// The value at one index of an input that takes several connections.
#[derive(Debug, Clone, Copy)]
pub struct IndexedValue {
  pub index: usize,
  pub value: Constant,
  /// Like `ResolvedInput::parameter`.
  pub parameter: Option<usize>,
}

/// What one operand of an input that takes several connections comes from.
#[derive(Debug, Clone, Copy)]
pub enum Operand<'a> {
  Cable(&'a Connection),
  Value(&'a IndexedValue),
}

impl ResolvedInput {
  /// The cables and values of the input, in the order of their indices.
  pub fn operands(&self) -> Vec<Operand<'_>> {
    let cables = self.connections.iter().map(|connection| (connection.index, Operand::Cable(connection)));
    let values = self.values.iter().map(|value| (Some(value.index), Operand::Value(value)));
    let mut operands = cables.chain(values).collect::<Vec<_>>();
    operands.sort_by_key(|(index, _)| *index);
    operands.into_iter().map(|(_, operand)| operand).collect()
  }
}

#[derive(Debug, Clone)]
pub struct AnalyzedNode {
  pub id: String,
  /// The unit of the node as the patch refers to it, e.g. `kahuna-std/adsr`. `None` for interfaces and merges.
  pub unit: Option<String>,
  pub behavior: Behavior,
  pub run_domain: Domain,
  pub inputs: Vec<ResolvedInput>,
  pub outputs: Vec<BufferRef>,
}

#[derive(Debug, Clone)]
pub struct RegionLanes {
  pub id: String,
  pub lanes: usize,
}

/// Nodes in topological order, each with resolved ports and derived domain.
#[derive(Debug, Clone)]
pub struct AnalyzedPatch {
  pub nodes: Vec<AnalyzedNode>,
  /// What is questionable about the patch without keeping it from running.
  pub warnings: Vec<Diagnostic>,
  /// The values that can arrive at the ports.
  pub ranges: PortRanges,
  /// What a host can automate, in the order of the patch.
  pub parameters: Vec<AnalyzedParameter>,
}

impl AnalyzedPatch {
  pub fn regions(&self) -> Vec<RegionLanes> {
    self.nodes
      .iter()
      .filter_map(|node| match &node.behavior {
        Behavior::Region { lanes, .. } => Some(RegionLanes {
          id: node.id.clone(),
          lanes: *lanes,
        }),
        _ => None,
      })
      .collect()
  }
}

/// Validates the patch against the catalog and returns its nodes in the order they run.
///
/// Warnings come with the result: in `AnalyzedPatch::warnings`, or among the errors.
///
/// All independent errors are reported. What only follows from an error is left out: the consumers of a
/// node whose outputs are unknown are not checked for what that node would have given them.
pub fn analyze(graph: &PatchGraph, catalog: &dyn UnitCatalog) -> Result<AnalyzedPatch, Diagnostics> {
  let all_placed = graph.placed_nodes();
  let mut seen = HashSet::new();
  let placed = all_placed.iter().filter(|placed| seen.insert(placed.node.id())).cloned().collect::<Vec<_>>();

  let mut analysis = Analysis {
    graph,
    catalog,
    outputs: HashMap::new(),
    nodes: Vec::new(),
    diagnostics: [
      node_id_errors(&all_placed),
      edge_endpoint_errors(graph, &placed),
      default_target_errors(graph, &placed),
    ]
    .concat(),
  };
  for step in evaluation_order(placed, graph) {
    match step {
      Step::Node(placed) => analysis.analyze_node(&placed),
      Step::Cycle(members) => analysis.report_cycle(&members),
    }
  }

  let (parameters, parameter_diagnostics) = analyze_parameters(graph, &analysis.nodes);
  analysis.diagnostics.extend(parameter_diagnostics);

  if analysis.diagnostics.iter().all(|diagnostic| diagnostic.severity == Severity::Warning) {
    bind_parameters(&mut analysis.nodes, &parameters);
    let ranges = derive_ranges(&analysis.nodes, &parameters);
    let unmapped = map_modulation_sources(&mut analysis.nodes, &ranges);
    if !unmapped.is_empty() {
      return Err(Diagnostics([analysis.diagnostics, unmapped].concat()));
    }
    let warnings = [analysis.diagnostics, range_warnings(&analysis.nodes, &ranges)].concat();
    Ok(AnalyzedPatch { nodes: analysis.nodes, warnings, ranges, parameters })
  } else {
    Err(Diagnostics(analysis.diagnostics))
  }
}

struct Analysis<'a> {
  graph: &'a PatchGraph,
  catalog: &'a dyn UnitCatalog,
  /// The output ports of the nodes analysed so far. A node that is missing here has unknown outputs,
  /// as has a port without buffer.
  outputs: HashMap<String, Vec<(String, Option<BufferRef>)>>,
  nodes: Vec<AnalyzedNode>,
  diagnostics: Vec<Diagnostic>,
}

/// An edge into a node, with the buffer it reads; `None` if an error has left that unknown.
type Wired<'a> = (&'a Edge, Option<BufferRef>);

impl<'a> Analysis<'a> {
  fn analyze_node(&mut self, placed: &PlacedNode) {
    let graph = self.graph;
    let node = placed.node;
    let wired = graph
      .edges
      .iter()
      .filter(|edge| edge.to.node == node.id())
      .map(|edge| (edge, self.resolve_source(edge)))
      .collect::<Vec<_>>();
    let sources = wired.iter().filter_map(|(_, source)| source.clone()).collect::<Vec<_>>();

    let behavior = match behavior_of(node, self.catalog) {
      Ok(behavior) => behavior,
      Err(error) => return self.diagnostics.push(error),
    };
    self.diagnostics.extend(unreadable_source_errors(placed, &wired));

    // a merge takes kind, type and lanes from what it merges
    let is_merge = matches!(node, Node::Merge { .. });
    if is_merge && sources.is_empty() && !wired.is_empty() {
      return;
    }
    let (run_domain, output_domain) = match derive_domains(placed, &sources) {
      Ok(domains) => domains,
      Err(error) => return self.diagnostics.push(error),
    };
    self.diagnostics.extend(averaged_events_error(node, &sources));

    let (input_ports, output_ports) = port_specs(&behavior, &sources);
    let defaults = defaults_of_node(graph, node.id());
    let errors_before = self.diagnostics.len();
    let inputs = resolve_inputs(node.id(), &input_ports, &wired, &defaults, accepts_defaults(&behavior), &mut self.diagnostics);
    let inputs_are_complete =
      self.diagnostics.len() == errors_before && wired.iter().all(|(_, source)| source.is_some());
    if accepts_defaults(&behavior) {
      self.diagnostics.extend(default_range_warnings(node.id(), &input_ports, &defaults));
    }

    let outputs = output_ports
      .iter()
      .map(|port| {
        let kind = resolved_output_kind(port.kind, &inputs);
        // without a signal, a value operator gives a parameter only if nothing is missing
        let is_known = port.kind != ValueKind::Number || kind == ValueKind::Signal || inputs_are_complete;
        let buffer = is_known.then(|| BufferRef {
          node_id: node.id().to_string(),
          port_name: port.name.clone(),
          kind,
          value_type: port.value_type.clone(),
          domain: output_domain.clone(),
        });
        (port.name.clone(), buffer)
      })
      .collect::<Vec<_>>();
    self.outputs.insert(node.id().to_string(), outputs.clone());

    self.nodes.push(AnalyzedNode {
      id: node.id().to_string(),
      unit: unit_of(node),
      behavior,
      run_domain,
      inputs,
      outputs: outputs.into_iter().filter_map(|(_, buffer)| buffer).collect(),
    });
  }

  fn resolve_source(&mut self, edge: &Edge) -> Option<BufferRef> {
    if edge.from.index.is_some() {
      let message = format!("output port '{}' must not be indexed", edge.from);
      self.diagnostics.push(Diagnostic::new(DiagnosticCode::InvalidIndex, message).at_edge(edge));
      return None;
    }
    let ports = self.outputs.get(&edge.from.node)?;
    match ports.iter().find(|(name, _)| *name == edge.from.port) {
      Some((_, buffer)) => buffer.clone(),
      None => {
        let message = format!("edge source '{}' does not exist", edge.from);
        let error = Diagnostic::new(DiagnosticCode::UnknownPort, message).at_port(&edge.from.node, &edge.from.port);
        self.diagnostics.push(error.at_edge(edge));
        None
      }
    }
  }

  fn report_cycle(&mut self, members: &[&str]) {
    let message = format!("patch graph contains a cycle among: {}", members.join(", "));
    let error = Diagnostic::new(DiagnosticCode::Cycle, message);
    self.diagnostics.push(match members.first() {
      Some(first) => error.at_node(first),
      None => error,
    });
  }
}

fn behavior_of(node: &Node, catalog: &dyn UnitCatalog) -> Result<Behavior, Diagnostic> {
  let error = |code, message: String| Diagnostic::new(code, message).at_node(node.id());
  match node {
    Node::Interface { interface, .. } => Ok(match interface {
      InterfaceKind::MidiIn => Behavior::MidiIn,
      InterfaceKind::MidiOut => Behavior::MidiOut,
      InterfaceKind::AudioIn => Behavior::AudioIn,
      InterfaceKind::AudioOut => Behavior::AudioOut,
    }),
    Node::Region { id, region, lanes, .. } => {
      let spec = catalog
        .find(region)
        .cloned()
        .ok_or_else(|| error(DiagnosticCode::UnknownUnit, format!("region '{id}' uses unknown unit '{region}'")))?;
      if !matches!(spec.call_style, CallStyle::Region) {
        let kind = unit_kind_name(&spec.call_style);
        let message = format!("region '{id}' uses the unit '{region}', which is a {kind} and not a region");
        return Err(error(DiagnosticCode::WrongUnitKind, message));
      }
      if *lanes == 0 {
        return Err(error(DiagnosticCode::InvalidLanes, format!("region '{id}' needs at least one lane")));
      }
      Ok(Behavior::Region { spec, lanes: *lanes })
    }
    Node::Module { id, unit } | Node::Converter { id, unit } | Node::Operator { id, unit } => {
      let spec = catalog
        .find(unit)
        .cloned()
        .ok_or_else(|| error(DiagnosticCode::UnknownUnit, format!("node '{id}' uses unknown unit '{unit}'")))?;
      let matches_node_kind = matches!(
        (node, &spec.call_style),
        (Node::Module { .. }, CallStyle::Module)
          | (Node::Converter { .. }, CallStyle::Converter)
          | (Node::Operator { .. }, CallStyle::ValueOperator { .. })
      );
      if !matches_node_kind {
        let kind = unit_kind_name(&spec.call_style);
        let message = format!("node '{id}' has the wrong kind for unit '{unit}', which is a {kind}");
        return Err(error(DiagnosticCode::WrongUnitKind, message));
      }
      Ok(Behavior::Unit { spec })
    }
    Node::Merge { mode, .. } => Ok(Behavior::Merge { mode: *mode }),
  }
}

fn unit_of(node: &Node) -> Option<String> {
  match node {
    Node::Module { unit, .. } | Node::Converter { unit, .. } | Node::Operator { unit, .. } => Some(unit.clone()),
    Node::Region { region, .. } => Some(region.clone()),
    Node::Interface { .. } | Node::Merge { .. } => None,
  }
}

fn unit_kind_name(call_style: &CallStyle) -> &'static str {
  match call_style {
    CallStyle::Module => "module",
    CallStyle::Converter => "converter",
    CallStyle::Region => "region",
    CallStyle::ValueOperator { .. } => "operator",
  }
}

/// The input and output ports of an `interface` node.
pub fn interface_ports(interface: InterfaceKind) -> (Vec<PortSpec>, Vec<PortSpec>) {
  let midi = || vec![PortSpec::required("midi_events", ValueKind::Events, ValueType::midi_event())];
  // audio, which no unit source declares
  let audio = ValueRange([Some(-1.0), Some(1.0)]);
  let channel = |name| PortSpec { range: Some(audio), ..PortSpec::required(name, ValueKind::Signal, ValueType::f32()) };
  let stereo = || ["left", "right"].map(channel).to_vec();
  match interface {
    InterfaceKind::MidiIn => (vec![], midi()),
    InterfaceKind::MidiOut => (midi(), vec![]),
    InterfaceKind::AudioIn => (vec![], stereo()),
    InterfaceKind::AudioOut => (stereo(), vec![]),
  }
}

/// A merge has the kind and the type of what it merges: signals and parameters are combined with `Mix`,
/// events are put one after another. Without a connection it has none yet; the missing connection is
/// reported when the inputs are resolved.
fn port_specs(behavior: &Behavior, sources: &[BufferRef]) -> (Vec<PortSpec>, Vec<PortSpec>) {
  match behavior {
    Behavior::MidiIn => interface_ports(InterfaceKind::MidiIn),
    Behavior::MidiOut => interface_ports(InterfaceKind::MidiOut),
    Behavior::AudioIn => interface_ports(InterfaceKind::AudioIn),
    Behavior::AudioOut => interface_ports(InterfaceKind::AudioOut),
    Behavior::Region { spec, .. } | Behavior::Unit { spec } => (spec.inputs.clone(), spec.outputs.clone()),
    Behavior::Merge { .. } => {
      let merged = sources.first().map_or_else(ValueType::f32, |source| source.value_type.clone());
      let kind = sources.first().map_or(ValueKind::Signal, |source| source.kind);
      (
        vec![PortSpec::required("in", kind, merged.clone())],
        vec![PortSpec::required("out", kind, merged)],
      )
    }
  }
}

/// Returns `(run_domain, output_domain)`.
///
/// What runs per lane is what a region lists in its `nodes`. A region runs once per lane of the region
/// around it, or once if it is outside of all; its outputs hold the lanes inside of it. A `merge` is the
/// only node that leaves the lanes of its region: it runs and has its output where the region around that
/// region runs. Anything coming into a region from outside reaches every lane.
fn derive_domains(placed: &PlacedNode, sources: &[BufferRef]) -> Result<(Domain, Domain), Diagnostic> {
  let id = placed.node.id();
  let enclosing = placed.regions.iter().map(|region| region.to_string()).collect::<Vec<_>>();
  let misplaced = |message: String| Diagnostic::new(DiagnosticCode::InvalidPlacement, message).at_node(id);

  match (placed.node, placed.region()) {
    (Node::Interface { .. }, Some(region)) => Err(misplaced(format!("interface '{id}' cannot be inside region '{region}'"))),
    (Node::Merge { .. }, None) => Err(misplaced(format!(
      "merge node '{id}' is outside of any region: put it into the nodes of the region it combines"
    ))),
    (Node::Region { .. }, _) => {
      Ok((Domain::of_path(&enclosing), Domain::of_path(&[enclosing.clone(), vec![id.to_string()]].concat())))
    }
    (Node::Merge { .. }, Some(region)) => {
      let all_sources_are_lanes_of_the_region = sources.iter().all(|source| source.domain == Domain::of_path(&enclosing));
      if sources.is_empty() || !all_sources_are_lanes_of_the_region {
        return Err(misplaced(format!("merge node '{id}' needs input from the region '{region}' it is in")));
      }
      let outside = Domain::of_path(&enclosing[..enclosing.len() - 1]);
      Ok((outside.clone(), outside))
    }
    _ => {
      let domain = Domain::of_path(&enclosing);
      Ok((domain.clone(), domain))
    }
  }
}

/// A node can read what is outside of all regions, and the lanes of the regions it is in. What other
/// lanes have produced reaches it only through a merge. A merge itself has its own, stricter rule.
fn unreadable_source_errors(placed: &PlacedNode, wired: &[Wired]) -> Vec<Diagnostic> {
  if matches!(placed.node, Node::Merge { .. }) {
    return Vec::new();
  }
  let id = placed.node.id();
  let enclosing = placed.regions.iter().map(|region| region.to_string()).collect::<Vec<_>>();
  wired
    .iter()
    .filter_map(|(edge, source)| {
      let source = source.as_ref().filter(|source| !source.domain.can_be_read_from(&enclosing))?;
      let other = source.domain.innermost_region().unwrap_or_default();
      let message = match enclosing.last() {
        Some(region) => format!("node '{id}' in region '{region}' reads the lanes of region '{other}'"),
        None => format!("node '{id}' is fed by the lanes of region '{other}', route it through a merge node of that region"),
      };
      Some(Diagnostic::new(DiagnosticCode::UnreadableLanes, message).at_port(id, &edge.to.port).at_edge(edge))
    })
    .collect()
}

fn averaged_events_error(node: &Node, sources: &[BufferRef]) -> Option<Diagnostic> {
  let Node::Merge { id, mode: MergeMode::Average } = node else { return None };
  sources.iter().any(|source| source.kind == ValueKind::Events).then(|| {
    let message = format!("merge node '{id}' joins events, which cannot be averaged: use the mode 'sum' to collect them");
    Diagnostic::new(DiagnosticCode::AveragedEvents, message).at_node(id)
  })
}

/// The values the patch gives to input ports of the node: port name and value.
/// Port name, index of the connection and value.
type NodeDefaults<'a> = Vec<(String, Option<usize>, &'a DefaultValue)>;

fn resolve_inputs(
  node_id: &str,
  ports: &[PortSpec],
  wired: &[Wired],
  defaults: &NodeDefaults,
  defaults_allowed: bool,
  diagnostics: &mut Vec<Diagnostic>,
) -> Vec<ResolvedInput> {
  let is_port = |name: &str| ports.iter().any(|port| port.name == name);
  diagnostics.extend(wired.iter().filter(|(edge, _)| !is_port(&edge.to.port)).map(|(edge, _)| {
    let message = format!("node '{node_id}' has no input port '{}'", edge.to.port);
    Diagnostic::new(DiagnosticCode::UnknownPort, message).at_port(node_id, &edge.to.port).at_edge(edge)
  }));
  diagnostics.extend(defaults.iter().filter(|(name, _, _)| !is_port(name)).map(|(name, _, _)| {
    let message = format!("node '{node_id}' has no input port '{name}', so it cannot have a default");
    Diagnostic::new(DiagnosticCode::UnknownPort, message).at_port(node_id, name)
  }));
  if !defaults.is_empty() && !defaults_allowed {
    let message = format!("node '{node_id}' cannot have defaults: only units have inputs with defaults");
    diagnostics.push(Diagnostic::new(DiagnosticCode::InvalidDefault, message).at_node(node_id));
  }

  ports
    .iter()
    .map(|port| {
      let of_port = defaults.iter().filter(|(name, _, _)| *name == port.name && defaults_allowed);
      let values = of_port.map(|(_, index, value)| (*index, *value)).collect::<Vec<_>>();
      resolve_input(node_id, port, wired, &values, defaults_allowed, diagnostics)
    })
    .collect()
}

fn resolve_input(
  node_id: &str,
  port: &PortSpec,
  wired: &[Wired],
  patch_defaults: &[(Option<usize>, &DefaultValue)],
  defaults_allowed: bool,
  diagnostics: &mut Vec<Diagnostic>,
) -> ResolvedInput {
  let edges = wired.iter().filter(|(edge, _)| edge.to.port == port.name).collect::<Vec<_>>();
  // with an edge or a value that could not be read, the port is not known to be missing anything
  let has_unknown_source = edges.iter().any(|(_, source)| source.is_none());
  // values that could not be used still count as given: they have their own error
  let has_patch_default = !patch_defaults.is_empty();
  let mut constant = None;
  let mut values = Vec::new();
  let mut value_indices = Vec::new();
  for &(index, value) in patch_defaults {
    let parsed = index_of_default(node_id, port, index).and_then(|index| Ok((index, constant_for(node_id, port, value)?)));
    match parsed {
      Ok((Some(index), value)) => {
        value_indices.push(index);
        values.push(IndexedValue { index, value, parameter: None });
      }
      Ok((None, value)) => constant = Some(value),
      Err(error) => diagnostics.push(error),
    }
  }
  values.sort_by_key(|value| value.index);

  let (modulating, feeding): (Vec<_>, Vec<_>) = edges.into_iter().partition(|(edge, _)| edge.is_modulation());
  let mut known = feeding
    .iter()
    .filter_map(|(edge, source)| {
      source.clone().map(|source| (*edge, Connection { index: edge.to.index, source }))
    })
    .collect::<Vec<_>>();
  known.sort_by_key(|(_, connection)| connection.index);

  diagnostics.extend(known.iter().filter_map(|(edge, connection)| type_mismatch(node_id, port, edge, &connection.source)));
  let connections = known.into_iter().map(|(_, connection)| connection).collect::<Vec<_>>();
  if !has_unknown_source {
    let can_have_default = defaults_allowed && matches!(port.kind, ValueKind::Parameter | ValueKind::Number);
    diagnostics.extend(connection_error(node_id, port, &connections, &value_indices, has_patch_default, can_have_default));
  }

  values.retain(|value| !connections.iter().any(|connection| connection.index == Some(value.index)));
  let has_start_value = !feeding.is_empty() || has_patch_default;
  let modulations = resolve_modulations(node_id, port, &modulating, has_start_value, defaults_allowed, diagnostics);

  ResolvedInput {
    port: port.clone(),
    connections,
    modulations,
    default: constant.or(port.default.map(Constant::Number)),
    parameter: None,
    values,
  }
}

/// A value belongs to one connection of an input that takes several, and to the port of any other.
fn index_of_default(node_id: &str, port: &PortSpec, index: Option<usize>) -> Result<Option<usize>, Diagnostic> {
  let target = format!("{node_id}.{}", port.name);
  let error = |message: String| Diagnostic::new(DiagnosticCode::InvalidDefault, message).at_port(node_id, &port.name);
  match (port.arity == Arity::Variadic, index) {
    (true, None) => Err(error(format!(
      "default for '{target}' is not possible: the port takes several connections, name one like '{target}[0]'"
    ))),
    (false, Some(_)) => Err(error(format!("default for '{target}' is not possible: input '{target}' is not indexed"))),
    (_, index) => Ok(index),
  }
}

/// The modulations of a port. Only `f32` parameters of modules can be modulated, by `f32` signals
/// and parameters, and the port needs a value to start from: a connection or a default of the patch.
fn resolve_modulations(
  node_id: &str,
  port: &PortSpec,
  modulating: &[&Wired],
  has_start_value: bool,
  is_module: bool,
  diagnostics: &mut Vec<Diagnostic>,
) -> Vec<Modulation> {
  if modulating.is_empty() {
    return Vec::new();
  }
  let target = format!("{node_id}.{}", port.name);
  let error = |message: String| Diagnostic::new(DiagnosticCode::InvalidModulation, message).at_port(node_id, &port.name);

  if !(is_module && port.kind == ValueKind::Parameter && port.arity != Arity::Variadic && port.value_type.matches(&ValueType::f32())) {
    diagnostics.push(error(format!("'{target}' cannot be modulated: 'low' and 'high' are for the f32 parameter inputs of modules")));
    return Vec::new();
  }
  if !has_start_value {
    diagnostics.push(error(format!(
      "'{target}' is modulated but has no value to start from: connect it or give it a value in the defaults of the patch"
    )));
  }

  modulating
    .iter()
    .filter_map(|(edge, source)| {
      let source = source.as_ref()?;
      match modulation(&target, edge, source) {
        Ok(modulation) => Some(modulation),
        Err(message) => {
          diagnostics.push(error(message).at_edge(edge));
          None
        }
      }
    })
    .collect()
}

fn modulation(target: &str, edge: &Edge, source: &BufferRef) -> Result<Modulation, String> {
  if !(matches!(source.kind, ValueKind::Signal | ValueKind::Parameter) && source.value_type.matches(&ValueType::f32())) {
    return Err(format!(
      "'{}.{}' cannot modulate '{target}': it provides {}, and only f32 signals and parameters modulate",
      source.node_id,
      source.port_name,
      describe(source.kind, &source.value_type)
    ));
  }
  if edge.to.index.is_some() {
    return Err(format!("input '{target}' is not indexed"));
  }
  let offset = |name: &str, value: &Option<serde_json::Number>| {
    let value = value.as_ref().and_then(|value| value.as_f64());
    value.map(|value| value as f32).ok_or_else(|| format!("the modulation of '{target}' needs a number as '{name}'"))
  };
  Ok(Modulation {
    source: source.clone(),
    low: offset("low", &edge.low)?,
    high: offset("high", &edge.high)?,
    source_range: [0.0, 1.0],
  })
}

/// Marks the inputs that start from a parameter. A parameter of a port that a cable feeds has no effect.
fn bind_parameters(nodes: &mut [AnalyzedNode], parameters: &[AnalyzedParameter]) {
  for (index, parameter) in parameters.iter().enumerate() {
    let input = nodes
      .iter_mut()
      .filter(|node| node.id == parameter.node)
      .flat_map(|node| node.inputs.iter_mut())
      .find(|input| input.port.name == parameter.port);
    let Some(input) = input else { continue };
    match parameter.index {
      // values at an index that a cable feeds are left out already
      Some(at) => {
        if let Some(value) = input.values.iter_mut().find(|value| value.index == at) {
          value.parameter = Some(index);
        }
      }
      None if input.connections.is_empty() => input.parameter = Some(index),
      None => {}
    }
  }
}

/// `low` and `high` say what the ends of a source's range add, so the source needs a range with both ends.
fn map_modulation_sources(nodes: &mut [AnalyzedNode], ranges: &PortRanges) -> Vec<Diagnostic> {
  let mut errors = Vec::new();
  for node in nodes {
    for input in &mut node.inputs {
      for modulation in &mut input.modulations {
        let source = format!("{}.{}", modulation.source.node_id, modulation.source.port_name);
        match ranges.outputs.get(&source).map(|range| range.0) {
          Some([Some(smallest), Some(largest)]) if (smallest as f32) < (largest as f32) => {
            modulation.source_range = [smallest as f32, largest as f32];
          }
          _ => {
            let target = format!("{}.{}", node.id, input.port.name);
            let message = format!(
              "'{source}' cannot modulate '{target}': its range is unknown, so nothing says what 'low' and 'high' stand for"
            );
            let error = Diagnostic::new(DiagnosticCode::InvalidModulation, message).at_port(&node.id, &input.port.name);
            errors.push(Diagnostic { edge: Some(EdgeLocation { from: source, to: target }), ..error });
          }
        }
      }
    }
  }
  errors
}

/// The inputs of units take defaults; those of interfaces and merges carry what is wired to them.
pub(crate) fn accepts_defaults(behavior: &Behavior) -> bool {
  matches!(behavior, Behavior::Unit { .. } | Behavior::Region { .. })
}

/// The value of a default for `port`: a number for an `f32` port, `true` or `false` for a `bool` port,
/// the name of a variant for a port of an enum type.
fn constant_for(node_id: &str, port: &PortSpec, value: &DefaultValue) -> Result<Constant, Diagnostic> {
  let target = format!("{node_id}.{}", port.name);
  let error = |message: String| Diagnostic::new(DiagnosticCode::InvalidDefault, message).at_port(node_id, &port.name);

  if !matches!(port.kind, ValueKind::Parameter | ValueKind::Number) {
    let takes = describe(port.kind, &port.value_type);
    return Err(error(format!("default for '{target}' is not possible: the port takes {takes}, and only parameters have defaults")));
  }
  if let Some(options) = &port.value_type.options {
    return choice_of(options, value)
      .map(Constant::Choice)
      .ok_or_else(|| error(format!("default for '{target}' must be one of {}", quoted_list(options))));
  }
  match (port.value_type.name.as_str(), value) {
    ("f32", DefaultValue::Number(number)) => number
      .as_f64()
      .map(|number| Constant::Number(number as f32))
      .ok_or_else(|| error(format!("default for '{target}' is not a number"))),
    ("bool", DefaultValue::Bool(flag)) => Ok(Constant::Bool(*flag)),
    ("f32", DefaultValue::Bool(_) | DefaultValue::Text(_)) => Err(error(format!("default for '{target}' must be a number"))),
    ("bool", DefaultValue::Number(_) | DefaultValue::Text(_)) => Err(error(format!("default for '{target}' must be true or false"))),
    (other, _) => Err(error(format!(
      "default for '{target}' is not possible: defaults are for ports of f32, bool and enums, this one takes {other}"
    ))),
  }
}

fn choice_of(options: &[String], value: &DefaultValue) -> Option<u32> {
  let DefaultValue::Text(name) = value else { return None };
  options.iter().position(|option| option == name).and_then(|index| u32::try_from(index).ok())
}

fn quoted_list(names: &[String]) -> String {
  names.iter().map(|name| format!("\"{name}\"")).collect::<Vec<_>>().join(", ")
}

/// The values in the `defaults` of the patch that lie outside the range of their port, also those a
/// connection wins over: they are in the file and apply as soon as the cable is gone.
fn default_range_warnings(node_id: &str, ports: &[PortSpec], defaults: &NodeDefaults) -> Vec<Diagnostic> {
  defaults
    .iter()
    .filter_map(|(name, index, value)| {
      let port = ports.iter().find(|port| port.name == *name)?;
      let range = port.range?;
      let DefaultValue::Number(number) = value else { return None };
      if range.contains(number.as_f64()?) {
        return None;
      }
      let at = index.map_or(String::new(), |index| format!("[{index}]"));
      let message = format!("default '{node_id}.{name}{at}' is {number}, outside the range {range} of the port");
      Some(Diagnostic::warning(DiagnosticCode::DefaultOutOfRange, message).at_port(node_id, name))
    })
    .collect()
}

/// The defaults of the patch whose port belongs to the node.
fn defaults_of_node<'a>(graph: &'a PatchGraph, node_id: &str) -> NodeDefaults<'a> {
  graph
    .defaults
    .iter()
    .filter_map(|(key, value)| {
      let port = key.parse::<PortRef>().ok()?;
      (port.node == node_id).then_some((port.port, port.index, value))
    })
    .collect()
}

/// Every key of `defaults` names a port of a node of the patch, like `adsr_0.release`.
fn default_target_errors(graph: &PatchGraph, placed: &[PlacedNode]) -> Vec<Diagnostic> {
  graph
    .defaults
    .keys()
    .filter_map(|key| {
      let invalid = |message: String| Some(Diagnostic::new(DiagnosticCode::InvalidDefault, message));
      match key.parse::<PortRef>() {
        Err(error) => invalid(format!("invalid key '{key}' in defaults: {error}")),
        Ok(port) if !placed.iter().any(|node| node.node.id() == port.node) => {
          let message = format!("default '{key}' is for the node '{}', which does not exist", port.node);
          Some(Diagnostic::new(DiagnosticCode::UnknownNode, message).at_port(&port.node, &port.port))
        }
        Ok(_) => None,
      }
    })
    .collect()
}

/// A value operator's `Number` output carries an audio signal as soon as one input does,
/// and a parameter otherwise.
fn resolved_output_kind(kind: ValueKind, inputs: &[ResolvedInput]) -> ValueKind {
  if kind != ValueKind::Number {
    return kind;
  }
  let any_signal = inputs
    .iter()
    .flat_map(|input| &input.connections)
    .any(|connection| connection.source.kind == ValueKind::Signal);
  if any_signal { ValueKind::Signal } else { ValueKind::Parameter }
}

/// What an error message calls a wire: its kind and the type it carries, e.g. `Signal of f32`.
fn describe(kind: ValueKind, value_type: &ValueType) -> String {
  format!("{kind:?} of {}", value_type.name)
}

fn type_mismatch(node_id: &str, port: &PortSpec, edge: &Edge, source: &BufferRef) -> Option<Diagnostic> {
  if port.kind.accepts(source.kind) && port.value_type.matches(&source.value_type) {
    return None;
  }
  let message = format!(
    "type mismatch on '{node_id}.{}': expected {}, but '{}.{}' provides {}",
    port.name,
    describe(port.kind, &port.value_type),
    source.node_id,
    source.port_name,
    describe(source.kind, &source.value_type)
  );
  Some(Diagnostic::new(DiagnosticCode::TypeMismatch, message).at_port(node_id, &port.name).at_edge(edge))
}

/// What is wrong with the number and the indices of the connections of an input.
fn connection_error(
  node_id: &str,
  port: &PortSpec,
  connections: &[Connection],
  value_indices: &[usize],
  has_default: bool,
  can_have_default: bool,
) -> Option<Diagnostic> {
  let target = format!("{node_id}.{}", port.name);
  let found = connections.len();
  // an index with a value counts like one with a cable, and an index with both counts once
  let cable_indices = connections.iter().filter_map(|connection| connection.index).collect::<Vec<_>>();
  let value_only = value_indices.iter().filter(|index| !cable_indices.contains(index)).count();
  let operands = found + value_only;
  let error = |code, message: String| Some(Diagnostic::new(code, message).at_port(node_id, &port.name));
  let indexed = connections.iter().any(|connection| connection.index.is_some());
  let not_indexed = || error(DiagnosticCode::InvalidIndex, format!("input '{target}' is not indexed"));

  match port.arity {
    Arity::Required if !(found == 1 || (found == 0 && has_default)) => {
      let hint = if can_have_default { ", or a value in the defaults of the patch" } else { "" };
      let code = if found == 0 { DiagnosticCode::MissingConnection } else { DiagnosticCode::TooManyConnections };
      error(code, format!("required input '{target}' needs exactly one connection, found {found}{hint}"))
    }
    Arity::Optional if found > 1 => {
      error(DiagnosticCode::TooManyConnections, format!("input '{target}' accepts at most one connection, found {found}"))
    }
    Arity::Required | Arity::Optional if indexed => not_indexed(),
    Arity::Variadic if operands < port.min_connections => error(
      DiagnosticCode::MissingConnection,
      format!("input '{target}' needs at least {} connections, found {operands}", port.min_connections),
    ),
    Arity::Variadic => index_error(&target, connections, value_indices)
      .and_then(|message| error(DiagnosticCode::InvalidIndex, message)),
    _ => None,
  }
}

/// The indices of a variadic input, of its cables and values together, count from 0 without gaps, and no
/// two cables share one.
fn index_error(target: &str, connections: &[Connection], value_indices: &[usize]) -> Option<String> {
  let Some(mut indices) = connections.iter().map(|connection| connection.index).collect::<Option<Vec<_>>>() else {
    return Some(format!("every connection to '{target}' needs an index"));
  };
  let value_only = value_indices.iter().filter(|index| !indices.contains(index)).copied().collect::<Vec<_>>();
  indices.extend(value_only);
  indices.sort_unstable();
  let contiguous = indices.iter().copied().eq(0..indices.len());
  (!contiguous).then(|| format!("indices of '{target}' must be contiguous and start at 0, found {indices:?}"))
}

/// Node ids are written like `adsr_0` or `to-freq_0`: a unit's short name and a number. Hyphens are
/// allowed because unit ids have them, and generated code spells them as underscores.
pub fn rust_name(id: &str) -> String {
  id.replace('-', "_")
}

fn is_valid_node_id(id: &str) -> bool {
  id.chars().next().is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
    && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

fn node_id_errors(placed: &[PlacedNode]) -> Vec<Diagnostic> {
  let mut seen = HashSet::new();
  let mut rust_names: HashMap<String, &str> = HashMap::new();
  placed
    .iter()
    .map(|placed| placed.node.id())
    .filter_map(|id| {
      let error = |code, message: String| Some(Diagnostic::new(code, message).at_node(id));
      if !seen.insert(id) {
        return error(DiagnosticCode::DuplicateNodeId, format!("duplicate node id '{id}'"));
      }
      if !is_valid_node_id(id) {
        let message = format!("node id '{id}' is not valid: start with a letter or '_', then use letters, digits, '_' and '-'");
        return error(DiagnosticCode::InvalidNodeId, message);
      }
      let other = rust_names.insert(rust_name(id), id)?;
      let message = format!("node ids '{other}' and '{id}' would both become '{}' in the generated code", rust_name(id));
      error(DiagnosticCode::InvalidNodeId, message)
    })
    .collect()
}

fn edge_endpoint_errors(graph: &PatchGraph, placed: &[PlacedNode]) -> Vec<Diagnostic> {
  let known_ids = placed.iter().map(|placed| placed.node.id()).collect::<HashSet<_>>();
  graph
    .edges
    .iter()
    .flat_map(|edge| [&edge.from, &edge.to].map(|end| (edge, end)))
    .filter(|(_, end)| !known_ids.contains(end.node.as_str()))
    .map(|(edge, end)| {
      let message = format!("edge references unknown node '{}'", end.node);
      Diagnostic::new(DiagnosticCode::UnknownNode, message).at_node(&end.node).at_edge(edge)
    })
    .collect()
}

enum Step<'a> {
  Node(PlacedNode<'a>),
  /// Nodes that feed each other, in the direction of the signal.
  Cycle(Vec<&'a str>),
}

/// Kahn-style ordering that keeps the declaration order among independent nodes. Each cycle is one step,
/// so that what follows it can still be ordered.
fn evaluation_order<'a>(placed: Vec<PlacedNode<'a>>, graph: &'a PatchGraph) -> Vec<Step<'a>> {
  let mut pending = placed;
  let mut steps = Vec::with_capacity(pending.len());

  while !pending.is_empty() {
    let ready = pending.iter().position(|candidate| pending_source(candidate.node.id(), graph, &pending).is_none());
    match ready {
      Some(position) => steps.push(Step::Node(pending.remove(position))),
      None => {
        let members = find_cycle(graph, &pending);
        pending.retain(|placed| !members.contains(&placed.node.id()));
        steps.push(Step::Cycle(members));
      }
    }
  }

  steps
}

/// A node that feeds `node` and is not ordered yet.
fn pending_source<'a>(node: &str, graph: &PatchGraph, pending: &[PlacedNode<'a>]) -> Option<&'a str> {
  graph
    .edges
    .iter()
    .filter(|edge| edge.to.node == node)
    .find_map(|edge| pending.iter().map(|placed| placed.node.id()).find(|id| *id == edge.from.node))
}

/// Follows the sources upstream until a node repeats. Only for when every pending node has a pending source.
fn find_cycle<'a>(graph: &PatchGraph, pending: &[PlacedNode<'a>]) -> Vec<&'a str> {
  let mut path = vec![pending[0].node.id()];
  loop {
    let Some(source) = pending_source(path[path.len() - 1], graph, pending) else { return path };
    if let Some(start) = path.iter().position(|id| *id == source) {
      let mut cycle = path.split_off(start);
      cycle.reverse();
      return cycle;
    }
    path.push(source);
  }
}
