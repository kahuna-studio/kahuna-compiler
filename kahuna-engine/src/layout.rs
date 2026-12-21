//! Which nodes a schedule has and where their instances and outputs are, so that the next schedule can
//! take them over.

use std::collections::HashMap;
use std::ops::Range;

pub(crate) type Layout = HashMap<NodeKey, NodeSlots>;

/// Two nodes of different patches with the same key are the same node.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct NodeKey {
    pub id: String,
    pub role: Role,
    /// Id and number of lanes of the regions the node is in, the outermost first; a region ends with itself.
    pub regions: Vec<(String, usize)>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum Role {
    MidiIn,
    MidiOut,
    AudioIn,
    AudioOut,
    /// A module, converter or region, with the unit as the patch refers to it.
    Unit(String),
}

pub(crate) struct NodeSlots {
    pub instances: Range<usize>,
    /// The output wires that keep their values, none for the IO nodes.
    pub outputs: Range<usize>,
}
