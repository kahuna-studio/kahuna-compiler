//! What tools and backends need to know about an instrument: the format of `instrument.toml` and
//! `patch.json`, the catalog of units a patch can use, and the analysis that turns patch and catalog
//! into nodes in the order they run.

pub mod analysis;
pub mod catalog;
pub mod diagnostics;
pub mod instrument;
mod operator_ranges;
pub mod parameters;
pub mod patch_graph;
pub mod ranges;
