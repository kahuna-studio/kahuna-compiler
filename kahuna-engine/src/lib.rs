//! Runs a patch without compiling it.
//!
//! An [`Engine`] is built from the result of `kahuna_patch::analysis::analyze`, which the code generator
//! reads as well, and from the units compiled into the host (`kahuna_core::dynamic`). It produces the same
//! samples as the patch the code generator writes for the same `patch.json`: it creates the unit instances
//! in the same order, runs the nodes in the same order, and resolves connections, defaults, modulations and
//! merges the same way.
//!
//! The plan is fixed: a changed patch needs a new engine.

mod planner;
mod step;

use eyre::Result;
use kahuna_core::dynamic::{UnitRegistry, Wire};
use kahuna_core::io_nodes::IoNodeFactory;
use kahuna_core::patch::KahunaPatch;
use kahuna_core::ModuleEnv;
use kahuna_patch::analysis::AnalyzedPatch;

use crate::step::Step;

/// A patch that is ready to run: the unit instances, one wire per output port, and the steps of a block.
pub struct Engine {
    wires: Vec<Wire>,
    steps: Vec<Step>,
}

impl Engine {
    /// Creates the wires and unit instances of `patch`. Fails if a unit is not part of `registry`, if
    /// the registry and the catalog of the analysis disagree about a unit, if connected ports have
    /// different value types, or if a merge combines values that cannot be merged.
    pub fn new(patch: &AnalyzedPatch, registry: &UnitRegistry, env: ModuleEnv, factory: &dyn IoNodeFactory) -> Result<Self> {
        let (wires, steps) = planner::plan(patch, registry, env, factory)?;
        Ok(Self { wires, steps })
    }
}

impl KahunaPatch for Engine {
    /// One block of at most `max_buffer_size` frames. More frames panic, as they do in generated code.
    fn process(&mut self, frames: usize) {
        for step in &mut self.steps {
            step.run(&mut self.wires, frames);
        }
    }
}

/// An engine is handed to the audio thread.
const _: () = {
    const fn assert_send<T: Send>() {}
    assert_send::<Engine>();
};
