use crate::diagnostics::{Diagnostic, DiagnosticCode, Diagnostics, EdgeLocation};
use eyre::{bail, Result};
use schemars::{json_schema, JsonSchema, Schema, SchemaGenerator};
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::BTreeMap;
use std::str::FromStr;

/// The JSON Schema of `patch.json`, generated from the types of this file: the structure of the format.
/// What it cannot say, such as that node ids are unique or that the ports of an edge exist and fit
/// together, is checked when the patch is analysed; `docs/patch-format.md` lists those rules.
pub fn patch_schema() -> serde_json::Value {
    serde_json::to_value(schemars::schema_for!(PatchGraph)).expect("a schema is JSON")
}

/// A Kahuna patch: the nodes, the edges between their ports, the values of unconnected ports and the
/// values a host can automate.
///
/// Minimal and forgiving: unknown fields are ignored so the graph can evolve.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Default, PartialEq, Eq)]
#[schemars(title = "Kahuna patch")]
pub struct PatchGraph {
    /// The nodes outside of all regions. A region lists the nodes inside of it.
    pub nodes: Vec<Node>,
    /// The cables, one flat list for the whole patch: nodes inside of regions are named by their id,
    /// which is unique across the patch.
    #[serde(default)]
    pub edges: Vec<Edge>,
    /// The values of input ports that have no connection, by port: `"adsr_0.release": 1.5`. They replace
    /// the default of the unit. A port without default, e.g. the frequency of an oscillator, needs no
    /// connection when it has a value here. A connection to the port wins over its value. An input that takes
    /// several connections has a value per index: `"mult_0.in[1]": 0.5`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    #[schemars(extend("propertyNames" = { "pattern": PORT_REF_PATTERN }))]
    pub defaults: BTreeMap<String, DefaultValue>,
    /// The values a host can automate, in the order it lists them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parameters: Vec<Parameter>,
}

/// A lowercase letter, then lowercase letters, digits and `_`.
const PARAMETER_ID_PATTERN: &str = r"^[a-z][a-z0-9_]*$";

/// A node id, a dot, a port name and optionally the index of a connection, like `mult_0.in[1]`.
const PORT_REF_PATTERN: &str = r"^[A-Za-z_][A-Za-z0-9_-]*\.[A-Za-z_][A-Za-z0-9_]*(\[[0-9]+\])?$";

/// The value of an input port in `PatchGraph::defaults`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum DefaultValue {
    Bool(bool),
    Number(serde_json::Number),
    /// The name of a variant, for a port of an enum type.
    Text(String),
}

/// A port whose value a host can automate. The port is one that can have a value in `defaults`, and
/// that value, else the default of the unit, is where the parameter starts.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
pub struct Parameter {
    /// What saved host projects refer to the parameter by: it stays when the patch is edited.
    #[schemars(extend("pattern" = PARAMETER_ID_PATTERN))]
    pub id: String,
    /// What the host shows.
    #[schemars(length(min = 1))]
    pub name: String,
    #[schemars(extend("pattern" = PORT_REF_PATTERN))]
    pub port: String,
    /// The smallest and the largest value of a number; the range of the port if left out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<[serde_json::Number; 2]>,
    /// What the values of a number are measured in, shown behind them, e.g. `Hz`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    /// How the knob of a number is divided: at `position`, from 0 to 1, the value is
    /// `low + (high - low) * position^(1 / skew)`. Below 1 gives the low end more of the knob.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(extend("exclusiveMinimum" = 0))]
    pub skew: Option<serde_json::Number>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Node {
    /// The way into or out of the instrument; `interface` says which one.
    Interface { id: String, interface: InterfaceKind },
    /// A frame around `nodes` that runs them once per lane, e.g. once per voice. `region` names the
    /// kind of region, which decides how the lanes come to be; `lanes` is how many there are.
    /// Whatever comes into the region from outside reaches every lane, and what leaves it
    /// passes through a `merge` in `nodes`.
    Region {
        id: String,
        /// The unit of the region in a library, like `kahuna-std/poly`.
        region: String,
        #[schemars(range(min = 1))]
        lanes: usize,
        #[serde(deserialize_with = "deserialize_nodes")]
        nodes: Vec<Node>,
    },
    /// A unit with state that processes signals, like `kahuna-std/adsr`. `unit` is `library/name`.
    Module { id: String, unit: String },
    /// A unit that turns one kind of stream into another, like `kahuna-std/to-freq`.
    Converter { id: String, unit: String },
    /// A value operator without state, like `kahuna-std/multiply`.
    Operator { id: String, unit: String },
    /// Combines the lanes of the region it is in, as `mode` says; the one way out of a region.
    Merge { id: String, mode: MergeMode },
}

impl Node {
    pub fn id(&self) -> &str {
        match self {
            Node::Interface { id, .. }
            | Node::Region { id, .. }
            | Node::Module { id, .. }
            | Node::Converter { id, .. }
            | Node::Operator { id, .. }
            | Node::Merge { id, .. } => id,
        }
    }
}

/// What an `interface` node connects the instrument to.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum InterfaceKind {
    MidiIn,
    MidiOut,
    AudioIn,
    AudioOut,
}

impl InterfaceKind {
    pub const ALL: [InterfaceKind; 4] = [Self::MidiIn, Self::MidiOut, Self::AudioIn, Self::AudioOut];
}

/// How a `merge` node combines the lanes.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MergeMode {
    Average,
    Sum,
}

impl MergeMode {
    pub const ALL: [MergeMode; 2] = [Self::Average, Self::Sum];
}

/// A node together with the ids of the regions whose `nodes` it is listed in, the outermost first.
#[derive(Debug, Clone)]
pub struct PlacedNode<'a> {
    pub node: &'a Node,
    pub regions: Vec<&'a str>,
}

impl PlacedNode<'_> {
    /// The region the node is listed in directly.
    pub fn region(&self) -> Option<&str> {
        self.regions.last().copied()
    }
}

impl PatchGraph {
    /// Every node of the graph, regions and the nodes inside them (at any depth), each region
    /// followed by its nodes, in the order they are written.
    pub fn placed_nodes(&self) -> Vec<PlacedNode<'_>> {
        fn collect<'a>(nodes: &'a [Node], regions: &[&'a str], placed: &mut Vec<PlacedNode<'a>>) {
            for node in nodes {
                placed.push(PlacedNode { node, regions: regions.to_vec() });
                if let Node::Region { id, nodes, .. } = node {
                    let inside = [regions, &[id.as_str()]].concat();
                    collect(nodes, &inside, placed);
                }
            }
        }

        let mut placed = Vec::new();
        collect(&self.nodes, &[], &mut placed);
        placed
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
pub struct Edge {
    pub from: PortRef,
    pub to: PortRef,
    /// `low` and `high` make the edge a modulation: the source's range is mapped onto `low` to `high`, and the
    /// result is added to the value of the port, both in the unit of the port (`-200` and `200` for a cutoff
    /// in Hz). `low` is what the smallest value of the source adds, `high` what its largest one adds; a `low`
    /// above `high` inverts the source. A port without both is fed by the edge as it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub low: Option<serde_json::Number>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub high: Option<serde_json::Number>,
}

impl Edge {
    pub fn is_modulation(&self) -> bool {
        self.low.is_some() || self.high.is_some()
    }
}

/// A reference to a node's port, optionally indexed — e.g. `mult_0.in[0]` or `merge_0.out`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(try_from = "String", into = "String")]
#[schemars(schema_with = "port_ref_schema")]
pub struct PortRef {
    pub node: String,
    pub port: String,
    pub index: Option<usize>,
}

fn port_ref_schema(_generator: &mut SchemaGenerator) -> Schema {
    json_schema!({
        "type": "string",
        "pattern": PORT_REF_PATTERN,
        "description": "A port of a node: `node.port`, or `node.port[index]` for one of the connections of an input that takes several.",
        "examples": ["freq_0.out", "mult_0.in[1]"]
    })
}

impl FromStr for PortRef {
    type Err = eyre::Error;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let (node, rest) = s.split_once('.').ok_or_else(|| {
            eyre::eyre!("invalid port reference '{s}': expected 'node.port' or 'node.port[index]'")
        })?;

        let (port, index) = if let Some(open) = rest.find('[') {
            let close = rest
              .rfind(']')
              .ok_or_else(|| eyre::eyre!("invalid port reference '{s}': unterminated '['"))?;
            let index_str = &rest[open + 1..close];
            let index = index_str.parse::<usize>().map_err(|_| {
                eyre::eyre!("invalid port reference '{s}': index '{index_str}' is not a number")
            })?;
            (&rest[..open], Some(index))
        } else {
            (rest, None)
        };

        Ok(PortRef {
            node: node.to_string(),
            port: port.to_string(),
            index,
        })
    }
}

impl TryFrom<String> for PortRef {
    type Error = eyre::Error;

    fn try_from(s: String) -> Result<Self, Self::Error> {
        s.parse()
    }
}

impl std::fmt::Display for PortRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.index {
            Some(i) => write!(f, "{}.{}[{}]", self.node, self.port, i),
            None => write!(f, "{}.{}", self.node, self.port),
        }
    }
}

impl From<PortRef> for String {
    fn from(port_ref: PortRef) -> String {
        port_ref.to_string()
    }
}

/// Reports every node, edge, default and parameter that cannot be read, not only the first.
impl FromStr for PatchGraph {
    type Err = Diagnostics;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        /// The entries stay raw JSON first, so that each one that fails to parse can be named in an error.
        #[derive(Deserialize)]
        struct RawPatchGraph {
            nodes: Vec<serde_json::Value>,
            #[serde(default)]
            edges: Vec<serde_json::Value>,
            #[serde(default)]
            defaults: BTreeMap<String, serde_json::Value>,
            #[serde(default)]
            parameters: Vec<serde_json::Value>,
        }

        let raw: RawPatchGraph = serde_json::from_str(s).map_err(|error| {
            let code = if error.is_data() { DiagnosticCode::InvalidPatch } else { DiagnosticCode::InvalidJson };
            Diagnostics(vec![parse_error(code, error)])
        })?;

        let (nodes, node_errors) = parse_each_node(raw.nodes);
        let mut errors = node_errors;
        let edges = raw
            .edges
            .into_iter()
            .enumerate()
            .filter_map(|(position, value)| parse_edge(position, value).map_err(|error| errors.push(error)).ok())
            .collect();
        let defaults = raw
            .defaults
            .into_iter()
            .filter_map(|(key, value)| parse_default(key, value).map_err(|error| errors.push(error)).ok())
            .collect();
        let parameters = raw
            .parameters
            .into_iter()
            .enumerate()
            .filter_map(|(position, value)| parse_parameter(position, value).map_err(|error| errors.push(error)).ok())
            .collect();

        if errors.is_empty() {
            Ok(PatchGraph { nodes, edges, defaults, parameters })
        } else {
            Err(Diagnostics(errors))
        }
    }
}

fn parse_error(code: DiagnosticCode, problem: impl std::fmt::Display) -> Diagnostic {
    Diagnostic::new(code, format!("failed to parse patch graph: {problem}"))
}

fn parse_each_node(values: Vec<serde_json::Value>) -> (Vec<Node>, Vec<Diagnostic>) {
    let (nodes, errors): (Vec<_>, Vec<_>) = values
        .into_iter()
        .enumerate()
        .map(|(position, value)| parse_node(position, value))
        .unzip();
    (nodes.into_iter().flatten().collect(), errors.into_iter().flatten().collect())
}

/// The nodes of a region are read one by one like those of the graph, then the region itself.
fn parse_node(position: usize, mut value: serde_json::Value) -> (Option<Node>, Vec<Diagnostic>) {
    let id = value.get("id").and_then(|id| id.as_str()).map(str::to_string);
    let described = describe_node(id.as_deref(), position);

    let inside = match value.get("kind").and_then(|kind| kind.as_str()) {
        Some("region") => value.get_mut("nodes").and_then(|nodes| nodes.as_array_mut()).map(std::mem::take),
        _ => None,
    };
    let (children, child_errors) = parse_each_node(inside.unwrap_or_default());
    let mut errors = child_errors
        .into_iter()
        .map(|error| {
            let message = error.message.replacen("failed to parse patch graph: ", &format!("failed to parse patch graph: {described}: "), 1);
            Diagnostic { message, ..error }
        })
        .collect::<Vec<_>>();

    let node = reject_replaced_kinds(&value).and_then(|()| Ok(serde_json::from_value::<Node>(value)?));
    match node {
        Ok(Node::Region { id, region, lanes, .. }) => (Some(Node::Region { id, region, lanes, nodes: children }), errors),
        Ok(node) => (Some(node), errors),
        Err(error) => {
            let error = parse_error(DiagnosticCode::InvalidNode, format!("{described}: {error:#}"));
            errors.push(match &id {
                Some(id) => error.at_node(id),
                None => error,
            });
            (None, errors)
        }
    }
}

fn describe_node(id: Option<&str>, position: usize) -> String {
    match id {
        Some(id) => format!("node '{id}'"),
        None => format!("node at position {position} has no id"),
    }
}

fn parse_edge(position: usize, value: serde_json::Value) -> Result<Edge, Diagnostic> {
    let end = |name: &str| value.get(name).and_then(|end| end.as_str()).unwrap_or_default().to_string();
    let location = EdgeLocation { from: end("from"), to: end("to") };
    let edge = reject_replaced_fields(&value).and_then(|()| Ok(serde_json::from_value::<Edge>(value)?));
    edge.map_err(|error| {
        let error = parse_error(DiagnosticCode::InvalidEdge, format!("edge at position {position}: {error:#}"));
        Diagnostic { edge: Some(location), ..error }
    })
}

fn parse_default(key: String, value: serde_json::Value) -> Result<(String, DefaultValue), Diagnostic> {
    match serde_json::from_value(value) {
        Ok(value) => Ok((key, value)),
        Err(error) => {
            let error = parse_error(DiagnosticCode::InvalidDefault, format!("default '{key}': {error}"));
            Err(match key.split_once('.') {
                Some((node, port)) => error.at_port(node, port),
                None => error,
            })
        }
    }
}

fn parse_parameter(position: usize, value: serde_json::Value) -> Result<Parameter, Diagnostic> {
    let described = match value.get("id").and_then(|id| id.as_str()) {
        Some(id) => format!("parameter '{id}'"),
        None => format!("parameter at position {position} has no id"),
    };
    serde_json::from_value(value)
        .map_err(|error| parse_error(DiagnosticCode::InvalidParameter, format!("{described}: {error}")))
}

/// The nodes of a region are parsed the same way as those of the graph, so a node at any depth is named in the error.
fn deserialize_nodes<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<Node>, D::Error> {
    let values = Vec::<serde_json::Value>::deserialize(deserializer)?;
    let (nodes, errors) = parse_each_node(values);
    if errors.is_empty() {
        Ok(nodes)
    } else {
        Err(serde::de::Error::custom(Diagnostics(errors)))
    }
}

/// Modulations written before they had `low` and `high` have an `amount`, which would otherwise be ignored and
/// turn the modulation into a connection.
fn reject_replaced_fields(edge: &serde_json::Value) -> Result<()> {
    if edge.get("amount").is_some() {
        bail!("'amount' is replaced by 'low' and 'high', what the smallest and the largest value of the source add to the port");
    }
    Ok(())
}

/// Patches written before regions have a `poly` node, with the nodes of its region next to it.
fn reject_replaced_kinds(node: &serde_json::Value) -> Result<()> {
    if node.get("kind").and_then(|kind| kind.as_str()) == Some("poly") {
        bail!(
            "the kind 'poly' is replaced by 'region': {{ \"kind\": \"region\", \"region\": \"poly\", \"lanes\": 8, \"nodes\": [..] }}, \
             with the nodes between the poly node and its merge in \"nodes\""
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_minimal() {
        let json = r#"
{
  "nodes": [
    { "id": "midi_in_0", "kind": "interface", "interface": "midi_in" },
    { "id": "audio_out_0", "kind": "interface", "interface": "audio_out" }
  ],
  "edges": []
}
"#;
        let graph: PatchGraph = json.parse().unwrap();
        assert_eq!(graph.nodes.len(), 2);
        assert_eq!(graph.edges.len(), 0);
        assert_eq!(graph.nodes[0].id(), "midi_in_0");
        assert!(
            matches!(&graph.nodes[0], Node::Interface { interface: InterfaceKind::MidiIn, .. })
        );
    }

    #[test]
    fn test_unknown_interface_and_merge_mode_name_the_node_and_the_allowed_values() {
        let cases = [
            (r#"{ "id": "cv_in_0", "kind": "interface", "interface": "cv_in" }"#, "node 'cv_in_0'", "`midi_in`, `midi_out`, `audio_in`, `audio_out`"),
            (r#"{ "id": "merge_0", "kind": "merge", "mode": "max" }"#, "node 'merge_0'", "`average` or `sum`"),
        ];

        for (node, named, allowed) in cases {
            let error = format!(r#"{{ "nodes": [ {node} ] }}"#).parse::<PatchGraph>().unwrap_err();

            let message = format!("{error:#}");
            assert!(message.contains(named) && message.contains(allowed), "{message}");
        }
    }

    #[test]
    fn test_unknown_node_kind_names_the_node() {
        let json = r#"{ "nodes": [ { "id": "reverb_0", "kind": "reverb" } ] }"#;

        let error = json.parse::<PatchGraph>().unwrap_err();

        let message = format!("{error:#}");
        assert!(message.contains("node 'reverb_0'") && message.contains("reverb"), "{message}");
    }

    #[test]
    fn test_node_without_id_is_reported_by_position() {
        let json = r#"{ "nodes": [ { "id": "a", "kind": "merge", "mode": "sum" }, { "kind": "merge", "mode": "sum" } ] }"#;

        let error = json.parse::<PatchGraph>().unwrap_err();

        assert!(format!("{error:#}").contains("node at position 1 has no id"), "{error:#}");
    }

    #[test]
    fn test_defaults_are_numbers_or_booleans_by_port() {
        let json = r#"{ "nodes": [], "defaults": { "adsr_0.release": 1.5, "lfo_0.frequency": 3, "gate_0.gate": true } }"#;

        let graph: PatchGraph = json.parse().unwrap();

        assert_eq!(graph.defaults.len(), 3);
        assert_eq!(graph.defaults["adsr_0.release"], DefaultValue::Number(serde_json::Number::from_f64(1.5).unwrap()));
        assert_eq!(graph.defaults["lfo_0.frequency"], DefaultValue::Number(3.into()));
        assert_eq!(graph.defaults["gate_0.gate"], DefaultValue::Bool(true));
    }

    #[test]
    fn test_an_edge_can_have_offsets() {
        let graph: PatchGraph = r#"{ "nodes": [], "edges": [
            { "from": "lfo_0.out", "to": "filter_0.cutoff", "low": -600, "high": 0.5 },
            { "from": "env_0.envelope", "to": "filter_0.cutoff" }
        ] }"#
            .parse()
            .unwrap();

        assert_eq!(graph.edges[0].low, Some((-600).into()));
        assert_eq!(graph.edges[0].high, serde_json::Number::from_f64(0.5));
        assert!(!graph.edges[1].is_modulation());
        assert!(!serde_json::to_string(&graph.edges[1]).unwrap().contains("low"));
    }

    #[test]
    fn test_an_offset_that_is_not_a_number_is_rejected() {
        let error = r#"{ "nodes": [], "edges": [ { "from": "a.out", "to": "b.in", "low": "half", "high": 1 } ] }"#
            .parse::<PatchGraph>()
            .unwrap_err();

        assert!(format!("{error:#}").contains("failed to parse patch graph"), "{error:#}");
    }

    #[test]
    fn test_an_amount_points_to_low_and_high() {
        let error = r#"{ "nodes": [], "edges": [ { "from": "a.out", "to": "b.in", "amount": 1 } ] }"#
            .parse::<PatchGraph>()
            .unwrap_err();

        assert!(format!("{error:#}").contains("replaced by 'low' and 'high'"), "{error:#}");
    }

    #[test]
    fn test_a_patch_without_defaults_has_none() {
        let graph: PatchGraph = r#"{ "nodes": [] }"#.parse().unwrap();

        assert!(graph.defaults.is_empty());
        assert!(!serde_json::to_string(&graph).unwrap().contains("defaults"));
    }

    #[test]
    fn test_a_default_that_is_neither_number_nor_boolean_nor_text_is_rejected() {
        let error = r#"{ "nodes": [], "defaults": { "adsr_0.release": [1] } }"#.parse::<PatchGraph>().unwrap_err();

        assert!(format!("{error:#}").contains("failed to parse patch graph"), "{error:#}");
    }

    const REGION_PATCH: &str = r#"
{
  "nodes": [
    { "id": "midi_in_0", "kind": "interface", "interface": "midi_in" },
    { "id": "poly_0", "kind": "region", "region": "kahuna-std/poly", "lanes": 8, "nodes": [
      { "id": "sine_0", "kind": "module", "unit": "kahuna-std/sine" },
      { "id": "merge_0", "kind": "merge", "mode": "sum" }
    ] },
    { "id": "audio_out_0", "kind": "interface", "interface": "audio_out" }
  ],
  "edges": []
}
"#;

    #[test]
    fn test_a_region_holds_its_nodes() {
        let graph: PatchGraph = REGION_PATCH.parse().unwrap();

        let Node::Region { region, lanes, nodes, .. } = &graph.nodes[1] else { panic!("not a region: {:?}", graph.nodes[1]) };
        assert_eq!((region.as_str(), *lanes), ("kahuna-std/poly", 8));
        assert_eq!(nodes.iter().map(Node::id).collect::<Vec<_>>(), ["sine_0", "merge_0"]);
    }

    #[test]
    fn test_placed_nodes_follow_the_order_they_are_written_in() {
        let graph: PatchGraph = REGION_PATCH.parse().unwrap();

        let placed = graph.placed_nodes().iter().map(|placed| (placed.node.id().to_string(), placed.region().map(str::to_string))).collect::<Vec<_>>();

        assert_eq!(
            placed,
            [
                ("midi_in_0".to_string(), None),
                ("poly_0".to_string(), None),
                ("sine_0".to_string(), Some("poly_0".to_string())),
                ("merge_0".to_string(), Some("poly_0".to_string())),
                ("audio_out_0".to_string(), None),
            ]
        );
    }

    #[test]
    fn test_placed_nodes_know_every_region_they_are_inside_of() {
        let json = r#"{ "nodes": [
            { "id": "outer_0", "kind": "region", "region": "lib/poly", "lanes": 2, "nodes": [
                { "id": "inner_0", "kind": "region", "region": "lib/unison", "lanes": 3, "nodes": [
                    { "id": "sine_0", "kind": "module", "unit": "kahuna-std/sine" }
                ] }
            ] }
        ], "edges": [] }"#;
        let graph: PatchGraph = json.parse().unwrap();

        let placed = graph.placed_nodes().iter().map(|placed| (placed.node.id().to_string(), placed.regions.join("/"))).collect::<Vec<_>>();

        assert_eq!(
            placed,
            [
                ("outer_0".to_string(), "".to_string()),
                ("inner_0".to_string(), "outer_0".to_string()),
                ("sine_0".to_string(), "outer_0/inner_0".to_string()),
            ]
        );
    }

    #[test]
    fn test_a_broken_node_inside_a_region_is_named() {
        let json = REGION_PATCH.replace("\"kind\": \"module\"", "\"kind\": \"reverb\"");

        let message = format!("{:#}", json.parse::<PatchGraph>().unwrap_err());

        assert!(message.contains("node 'poly_0'") && message.contains("node 'sine_0'") && message.contains("reverb"), "{message}");
    }

    #[test]
    fn test_the_poly_kind_points_to_regions() {
        let json = r#"{ "nodes": [ { "id": "poly_0", "kind": "poly", "voices": 8 } ] }"#;

        let message = format!("{:#}", json.parse::<PatchGraph>().unwrap_err());

        assert!(message.contains("node 'poly_0'") && message.contains("replaced by 'region'"), "{message}");
    }

    #[test]
    fn test_parse_port_ref_with_index() {
        let port_ref: PortRef = "mult_0.in[0]".parse().unwrap();
        assert_eq!(port_ref.node, "mult_0");
        assert_eq!(port_ref.port, "in");
        assert_eq!(port_ref.index, Some(0));
    }

    #[test]
    fn test_parse_port_ref_without_index() {
        let port_ref: PortRef = "merge_0.out".parse().unwrap();
        assert_eq!(port_ref.node, "merge_0");
        assert_eq!(port_ref.port, "out");
        assert_eq!(port_ref.index, None);
    }

    #[test]
    fn test_parse_edges_with_port_refs() {
        let json = r#"
{
  "nodes": [
    { "id": "mult_0", "kind": "module", "unit": "kahuna_std::Multiply" }
  ],
  "edges": [
    { "from": "sine_osc_0.out", "to": "mult_0.in[0]" }
  ]
}
"#;
        let graph: PatchGraph = json.parse().unwrap();
        assert_eq!(graph.edges[0].to.node, "mult_0");
        assert_eq!(graph.edges[0].to.index, Some(0));
    }
}
