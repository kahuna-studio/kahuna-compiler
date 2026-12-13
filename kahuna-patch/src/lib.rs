//! What every backend needs to know about a patch: the format of `patch.json`, the catalog of units
//! a patch can use, and the analysis that turns both into nodes in the order they run.

pub mod analysis;
pub mod catalog;
pub mod patch_graph;
