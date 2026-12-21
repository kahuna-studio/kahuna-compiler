use eyre::{bail, ensure, eyre, Result, WrapErr};
use std::collections::{HashMap, HashSet};
use crate::catalog::{Arity, CallStyle, PortSpec, UnitCatalog, UnitSpec, ValueKind, ValueType};
use crate::patch_graph::{DefaultValue, Edge, Node, PatchGraph, PlacedNode, PortRef};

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MergeMode {
  Average,
  Sum,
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

/// A value the generated code passes for an input port that has no connection.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Constant {
  Number(f32),
  Bool(bool),
}

/// An edge with an `amount`: its source times the amount is added to the value of the port.
#[derive(Debug, Clone)]
pub struct Modulation {
  pub source: BufferRef,
  pub amount: f32,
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

pub fn analyze(graph: &PatchGraph, catalog: &dyn UnitCatalog) -> Result<AnalyzedPatch> {
  let placed = graph.placed_nodes();
  validate_node_ids(&placed)?;
  validate_edge_endpoints(graph, &placed)?;
  validate_default_targets(graph, &placed)?;

  let nodes = topological_order(placed, graph)?
    .into_iter()
    .try_fold(Vec::new(), |mut analyzed, placed| {
      let analyzed_node = analyze_node(&placed, graph, catalog, &analyzed)
        .wrap_err_with(|| format!("while analyzing node '{}'", placed.node.id()))?;
      analyzed.push(analyzed_node);
      Ok::<_, eyre::Report>(analyzed)
    })?;

  Ok(AnalyzedPatch { nodes })
}

fn analyze_node(
  placed: &PlacedNode,
  graph: &PatchGraph,
  catalog: &dyn UnitCatalog,
  analyzed: &[AnalyzedNode],
) -> Result<AnalyzedNode> {
  let node = placed.node;
  let wired = graph
    .edges
    .iter()
    .filter(|edge| edge.to.node == node.id())
    .map(|edge| resolve_source(edge, analyzed).map(|source| (edge, source)))
    .collect::<Result<Vec<_>>>()?;
  let sources = wired
    .iter()
    .map(|(_, source)| source.clone())
    .collect::<Vec<_>>();

  let (run_domain, output_domain) = derive_domains(placed, &sources)?;
  let behavior = behavior_of(node, catalog)?;
  let (input_ports, output_ports) = port_specs(&behavior, &sources);

  let defaults = defaults_of_node(graph, node.id());
  let inputs = resolve_inputs(node.id(), &input_ports, &wired, &defaults, accepts_defaults(&behavior))?;
  let outputs = output_ports
    .iter()
    .map(|port| BufferRef {
      node_id: node.id().to_string(),
      port_name: port.name.clone(),
      kind: resolved_output_kind(port.kind, &inputs),
      value_type: port.value_type.clone(),
      domain: output_domain.clone(),
    })
    .collect();

  Ok(AnalyzedNode {
    id: node.id().to_string(),
    unit: unit_of(node),
    behavior,
    run_domain,
    inputs,
    outputs,
  })
}

fn behavior_of(node: &Node, catalog: &dyn UnitCatalog) -> Result<Behavior> {
  match node {
    Node::Interface { interface, .. } => match interface.as_str() {
      "midi_in" => Ok(Behavior::MidiIn),
      "midi_out" => Ok(Behavior::MidiOut),
      "audio_in" => Ok(Behavior::AudioIn),
      "audio_out" => Ok(Behavior::AudioOut),
      other => bail!("interface '{other}' is not supported yet"),
    },
    Node::Region { id, region, lanes, .. } => {
      let spec = catalog
        .find(region)
        .cloned()
        .ok_or_else(|| eyre!("region '{id}' uses unknown unit '{region}'"))?;
      ensure!(
        matches!(spec.call_style, CallStyle::Region),
        "region '{id}' uses the unit '{region}', which is a {} and not a region",
        unit_kind_name(&spec.call_style)
      );
      ensure!(*lanes > 0, "region '{id}' needs at least one lane");
      Ok(Behavior::Region { spec, lanes: *lanes })
    }
    Node::Module { id, unit } | Node::Converter { id, unit } | Node::Operator { id, unit } => {
      let spec = catalog
        .find(unit)
        .cloned()
        .ok_or_else(|| eyre!("node '{id}' uses unknown unit '{unit}'"))?;
      let matches_node_kind = matches!(
        (node, &spec.call_style),
        (Node::Module { .. }, CallStyle::Module)
          | (Node::Converter { .. }, CallStyle::Converter)
          | (Node::Operator { .. }, CallStyle::ValueOperator { .. })
      );
      ensure!(matches_node_kind, "node '{id}' has the wrong kind for unit '{unit}', which is a {}", unit_kind_name(&spec.call_style));
      Ok(Behavior::Unit { spec })
    }
    Node::Merge { mode, .. } => match mode.as_str() {
      "average" => Ok(Behavior::Merge {
        mode: MergeMode::Average,
      }),
      "sum" => Ok(Behavior::Merge {
        mode: MergeMode::Sum,
      }),
      other => bail!("merge mode '{other}' is not supported (expected 'average' or 'sum')"),
    },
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

/// A merge has the kind and the type of what it merges: signals and parameters are combined with `Mix`,
/// events are put one after another. Without a connection it has none yet; the missing connection is
/// reported when the inputs are resolved.
fn port_specs(behavior: &Behavior, sources: &[BufferRef]) -> (Vec<PortSpec>, Vec<PortSpec>) {
  match behavior {
    Behavior::MidiIn => (
      vec![],
      vec![PortSpec::required("midi_events", ValueKind::Events, ValueType::midi_event())],
    ),
    Behavior::MidiOut => (
      vec![PortSpec::required("midi_events", ValueKind::Events, ValueType::midi_event())],
      vec![],
    ),
    Behavior::AudioIn => (
      vec![],
      vec![
        PortSpec::required("left", ValueKind::Signal, ValueType::f32()),
        PortSpec::required("right", ValueKind::Signal, ValueType::f32()),
      ],
    ),
    Behavior::AudioOut => (
      vec![
        PortSpec::required("left", ValueKind::Signal, ValueType::f32()),
        PortSpec::required("right", ValueKind::Signal, ValueType::f32()),
      ],
      vec![],
    ),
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
fn derive_domains(placed: &PlacedNode, sources: &[BufferRef]) -> Result<(Domain, Domain)> {
  let id = placed.node.id();
  let enclosing = placed.regions.iter().map(|region| region.to_string()).collect::<Vec<_>>();

  match (placed.node, placed.region()) {
    (Node::Interface { .. }, Some(region)) => bail!("interface '{id}' cannot be inside region '{region}'"),
    (Node::Merge { .. }, None) => {
      bail!("merge node '{id}' is outside of any region: put it into the nodes of the region it combines")
    }
    (Node::Region { id, .. }, _) => {
      ensure_sources_are_readable(id, &enclosing, sources)?;
      Ok((Domain::of_path(&enclosing), Domain::of_path(&[enclosing.clone(), vec![id.clone()]].concat())))
    }
    (Node::Merge { .. }, Some(region)) => {
      let all_sources_are_lanes_of_the_region = sources.iter().all(|source| source.domain == Domain::of_path(&enclosing));
      ensure!(
        !sources.is_empty() && all_sources_are_lanes_of_the_region,
        "merge node '{id}' needs input from the region '{region}' it is in"
      );
      let outside = Domain::of_path(&enclosing[..enclosing.len() - 1]);
      Ok((outside.clone(), outside))
    }
    _ => {
      ensure_sources_are_readable(id, &enclosing, sources)?;
      let domain = Domain::of_path(&enclosing);
      Ok((domain.clone(), domain))
    }
  }
}

/// A node can read what is outside of all regions, and the lanes of the regions it is in. What other
/// lanes have produced reaches it only through a merge.
fn ensure_sources_are_readable(id: &str, enclosing: &[String], sources: &[BufferRef]) -> Result<()> {
  let Some(unreadable) = sources.iter().find(|source| !source.domain.can_be_read_from(enclosing)) else {
    return Ok(());
  };
  let other = unreadable.domain.innermost_region().unwrap_or_default();
  match enclosing.last() {
    Some(region) => bail!("node '{id}' in region '{region}' reads the lanes of region '{other}'"),
    None => bail!("node '{id}' is fed by the lanes of region '{other}', route it through a merge node of that region"),
  }
}

/// The values the patch gives to input ports of the node: port name and value.
type NodeDefaults<'a> = Vec<(String, &'a DefaultValue)>;

fn resolve_inputs(
  node_id: &str,
  ports: &[PortSpec],
  wired: &[(&Edge, BufferRef)],
  defaults: &NodeDefaults,
  defaults_allowed: bool,
) -> Result<Vec<ResolvedInput>> {
  if let Some((edge, _)) = wired
    .iter()
    .find(|(edge, _)| !ports.iter().any(|port| port.name == edge.to.port))
  {
    bail!("node '{node_id}' has no input port '{}'", edge.to.port);
  }
  if let Some((port, _)) = defaults.iter().find(|(name, _)| !ports.iter().any(|port| port.name == *name)) {
    bail!("node '{node_id}' has no input port '{port}', so it cannot have a default");
  }
  ensure!(
    defaults.is_empty() || defaults_allowed,
    "node '{node_id}' cannot have defaults: only modules and operators have inputs with defaults"
  );

  ports
    .iter()
    .map(|port| {
      let value = defaults.iter().find(|(name, _)| *name == port.name).map(|(_, value)| *value);
      resolve_input(node_id, port, wired, value, defaults_allowed)
    })
    .collect()
}

fn resolve_input(
  node_id: &str,
  port: &PortSpec,
  wired: &[(&Edge, BufferRef)],
  patch_default: Option<&DefaultValue>,
  defaults_allowed: bool,
) -> Result<ResolvedInput> {
  let (modulating, feeding): (Vec<_>, Vec<_>) = wired
    .iter()
    .filter(|(edge, _)| edge.to.port == port.name)
    .partition(|(edge, _)| edge.amount.is_some());
  let mut connections = feeding
    .into_iter()
    .map(|(edge, source)| Connection {
      index: edge.to.index,
      source: source.clone(),
    })
    .collect::<Vec<_>>();
  connections.sort_by_key(|connection| connection.index);

  let patch_default = patch_default.map(|value| constant_for(node_id, port, value)).transpose()?;
  let can_have_default = defaults_allowed && matches!(port.kind, ValueKind::Parameter | ValueKind::Number);
  validate_connections(node_id, port, &connections, patch_default.is_some(), can_have_default)?;

  let modulations = resolve_modulations(node_id, port, &modulating, !connections.is_empty() || patch_default.is_some(), defaults_allowed)?;

  Ok(ResolvedInput {
    port: port.clone(),
    connections,
    modulations,
    default: patch_default.or(port.default.map(Constant::Number)),
  })
}

/// The edges with an `amount` to a port. Only `f32` parameters of modules can be modulated, by `f32` signals
/// and parameters, and the port needs a value to start from: a connection or a default of the patch.
fn resolve_modulations(
  node_id: &str,
  port: &PortSpec,
  modulating: &[&(&Edge, BufferRef)],
  has_start_value: bool,
  is_module: bool,
) -> Result<Vec<Modulation>> {
  if modulating.is_empty() {
    return Ok(Vec::new());
  }
  let target = format!("{node_id}.{}", port.name);
  ensure!(
    is_module && port.kind == ValueKind::Parameter && port.arity != Arity::Variadic && port.value_type.matches(&ValueType::f32()),
    "'{target}' cannot be modulated: an amount is for the f32 parameter inputs of modules"
  );
  ensure!(
    has_start_value,
    "'{target}' is modulated but has no value to start from: connect it or give it a value in the defaults of the patch"
  );

  modulating
    .iter()
    .map(|(edge, source)| {
      ensure!(
        matches!(source.kind, ValueKind::Signal | ValueKind::Parameter) && source.value_type.matches(&ValueType::f32()),
        "'{}.{}' cannot modulate '{target}': it provides {}, and only f32 signals and parameters modulate",
        source.node_id,
        source.port_name,
        describe(source.kind, &source.value_type)
      );
      ensure!(edge.to.index.is_none(), "input '{target}' is not indexed");
      let amount = edge.amount.as_ref().and_then(|amount| amount.as_f64()).ok_or_else(|| eyre!("the amount of the edge to '{target}' is not a number"))?;
      Ok(Modulation { source: source.clone(), amount: amount as f32 })
    })
    .collect()
}

/// Only modules and value operators take defaults: the inputs of the other nodes are events or lanes.
fn accepts_defaults(behavior: &Behavior) -> bool {
  matches!(behavior, Behavior::Unit { spec } if matches!(spec.call_style, CallStyle::Module | CallStyle::ValueOperator { .. }))
}

/// The value of a default for `port`: a number for an `f32` port, `true` or `false` for a `bool` port.
fn constant_for(node_id: &str, port: &PortSpec, value: &DefaultValue) -> Result<Constant> {
  ensure!(
    port.arity != Arity::Variadic,
    "default for '{node_id}.{}' is not possible: the port takes several connections",
    port.name
  );
  ensure!(
    matches!(port.kind, ValueKind::Parameter | ValueKind::Number),
    "default for '{node_id}.{}' is not possible: the port takes {}, and only parameters have defaults",
    port.name,
    describe(port.kind, &port.value_type)
  );
  match (port.value_type.name.as_str(), value) {
    ("f32", DefaultValue::Number(number)) => {
      let number = number.as_f64().ok_or_else(|| eyre!("default for '{node_id}.{}' is not a number", port.name))?;
      Ok(Constant::Number(number as f32))
    }
    ("bool", DefaultValue::Bool(flag)) => Ok(Constant::Bool(*flag)),
    ("f32", DefaultValue::Bool(_)) => bail!("default for '{node_id}.{}' must be a number", port.name),
    ("bool", DefaultValue::Number(_)) => bail!("default for '{node_id}.{}' must be true or false", port.name),
    (other, _) => bail!(
      "default for '{node_id}.{}' is not possible: defaults are for ports of f32 and bool, this one takes {other}",
      port.name
    ),
  }
}

/// The defaults of the patch whose port belongs to the node.
fn defaults_of_node<'a>(graph: &'a PatchGraph, node_id: &str) -> NodeDefaults<'a> {
  graph
    .defaults
    .iter()
    .filter_map(|(key, value)| {
      let port = key.parse::<PortRef>().ok()?;
      (port.node == node_id).then_some((port.port, value))
    })
    .collect()
}

/// Every key of `defaults` names a port of a node of the patch, like `adsr_0.release`.
fn validate_default_targets(graph: &PatchGraph, placed: &[PlacedNode]) -> Result<()> {
  for key in graph.defaults.keys() {
    let port = key.parse::<PortRef>().wrap_err_with(|| format!("invalid key '{key}' in defaults"))?;
    ensure!(port.index.is_none(), "invalid key '{key}' in defaults: a default belongs to a port, not to one of its connections");
    ensure!(
      placed.iter().any(|node| node.node.id() == port.node),
      "default '{key}' is for the node '{}', which does not exist",
      port.node
    );
  }
  Ok(())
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

fn validate_connections(
  node_id: &str,
  port: &PortSpec,
  connections: &[Connection],
  has_default: bool,
  can_have_default: bool,
) -> Result<()> {
  if let Some(mismatch) = connections.iter().find(|connection| {
    !port.kind.accepts(connection.source.kind) || !port.value_type.matches(&connection.source.value_type)
  }) {
    bail!(
            "type mismatch on '{node_id}.{}': expected {}, but '{}.{}' provides {}",
            port.name,
            describe(port.kind, &port.value_type),
            mismatch.source.node_id,
            mismatch.source.port_name,
            describe(mismatch.source.kind, &mismatch.source.value_type)
        );
  }

  match port.arity {
    Arity::Required => {
      let hint = if can_have_default { ", or a value in the defaults of the patch" } else { "" };
      ensure!(
                connections.len() == 1 || (connections.is_empty() && has_default),
                "required input '{node_id}.{}' needs exactly one connection, found {}{hint}",
                port.name,
                connections.len()
            );
      validate_unindexed(node_id, port, connections)
    }
    Arity::Optional => {
      ensure!(
                connections.len() <= 1,
                "input '{node_id}.{}' accepts at most one connection, found {}",
                port.name,
                connections.len()
            );
      validate_unindexed(node_id, port, connections)
    }
    Arity::Variadic => {
      ensure!(
                connections.len() >= port.min_connections,
                "input '{node_id}.{}' needs at least {} connections, found {}",
                port.name,
                port.min_connections,
                connections.len()
            );
      validate_contiguous_indices(node_id, port, connections)
    }
  }
}

fn validate_unindexed(node_id: &str, port: &PortSpec, connections: &[Connection]) -> Result<()> {
  ensure!(
        connections
            .iter()
            .all(|connection| connection.index.is_none()),
        "input '{node_id}.{}' is not indexed",
        port.name
    );
  Ok(())
}

fn validate_contiguous_indices(
  node_id: &str,
  port: &PortSpec,
  connections: &[Connection],
) -> Result<()> {
  let indices = connections
    .iter()
    .map(|connection| connection.index)
    .collect::<Option<Vec<_>>>()
    .ok_or_else(|| eyre!("every connection to '{node_id}.{}' needs an index", port.name))?;

  ensure!(
        !indices.is_empty() && indices.iter().copied().eq(0..indices.len()),
        "indices of '{node_id}.{}' must be contiguous and start at 0, found {indices:?}",
        port.name
    );
  Ok(())
}

fn resolve_source(edge: &Edge, analyzed: &[AnalyzedNode]) -> Result<BufferRef> {
  ensure!(
        edge.from.index.is_none(),
        "output port '{}' must not be indexed",
        edge.from
    );

  analyzed
    .iter()
    .find(|node| node.id == edge.from.node)
    .and_then(|node| {
      node.outputs
        .iter()
        .find(|output| output.port_name == edge.from.port)
    })
    .cloned()
    .ok_or_else(|| eyre!("edge source '{}' does not exist", edge.from))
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

fn validate_node_ids(placed: &[PlacedNode]) -> Result<()> {
  let mut seen = HashSet::new();
  if let Some(duplicate) = placed.iter().map(|placed| placed.node.id()).find(|id| !seen.insert(*id)) {
    bail!("duplicate node id '{duplicate}'");
  }

  let mut rust_names: HashMap<String, &str> = HashMap::new();
  for id in placed.iter().map(|placed| placed.node.id()) {
    ensure!(
      is_valid_node_id(id),
      "node id '{id}' is not valid: start with a letter or '_', then use letters, digits, '_' and '-'"
    );
    if let Some(other) = rust_names.insert(rust_name(id), id) {
      bail!("node ids '{other}' and '{id}' would both become '{}' in the generated code", rust_name(id));
    }
  }
  Ok(())
}

fn validate_edge_endpoints(graph: &PatchGraph, placed: &[PlacedNode]) -> Result<()> {
  let known_ids = placed.iter().map(|placed| placed.node.id()).collect::<HashSet<_>>();
  let unknown = graph
    .edges
    .iter()
    .flat_map(|edge| [&edge.from, &edge.to])
    .find(|port| !known_ids.contains(port.node.as_str()));

  match unknown {
    Some(port) => bail!("edge references unknown node '{}'", port.node),
    None => Ok(()),
  }
}

/// Kahn-style ordering that keeps the declaration order among independent nodes.
fn topological_order<'a>(placed: Vec<PlacedNode<'a>>, graph: &PatchGraph) -> Result<Vec<PlacedNode<'a>>> {
  let mut pending = placed;
  let mut ordered: Vec<PlacedNode<'a>> = Vec::with_capacity(pending.len());

  while !pending.is_empty() {
    let ready_position = pending
      .iter()
      .position(|candidate| all_sources_ordered(candidate.node, graph, &ordered))
      .ok_or_else(|| {
        let stuck = pending.iter().map(|placed| placed.node.id()).collect::<Vec<_>>();
        eyre!("patch graph contains a cycle among: {}", stuck.join(", "))
      })?;
    ordered.push(pending.remove(ready_position));
  }

  Ok(ordered)
}

fn all_sources_ordered(candidate: &Node, graph: &PatchGraph, ordered: &[PlacedNode]) -> bool {
  graph
    .edges
    .iter()
    .filter(|edge| edge.to.node == candidate.id())
    .all(|edge| ordered.iter().any(|done| done.node.id() == edge.from.node))
}
