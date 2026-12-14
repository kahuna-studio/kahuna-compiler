//! Runs a patch without compiling it.
//!
//! An [`Engine`] is built from the result of `kahuna_patch::analysis::analyze`, which the code generator
//! reads as well, and from the units compiled into the host (`kahuna_core::dynamic`). It produces the same
//! samples as the patch the code generator writes for the same `patch.json`: it creates the unit instances
//! in the same order, runs the nodes in the same order, and resolves connections, defaults, modulations and
//! merges the same way.
//!
//! [`Engine::editable`] also returns an [`Editor`], with which the patch is changed while the engine plays.

mod editor;
mod layout;
mod planner;
mod schedule;
mod step;

use eyre::Result;
use kahuna_core::dynamic::UnitRegistry;
use kahuna_core::io_nodes::IoNodeFactory;
use kahuna_core::patch::KahunaPatch;
use kahuna_core::ModuleEnv;
use kahuna_patch::analysis::AnalyzedPatch;

pub use crate::editor::{Editor, MAX_PENDING_UPDATES};

use crate::editor::Updates;
use crate::layout::Layout;
use crate::schedule::Schedule;

/// A patch that is ready to run.
pub struct Engine {
    schedule: Schedule,
    /// `None` for an engine without an editor.
    updates: Option<Updates>,
}

impl Engine {
    /// An engine that plays `patch` for as long as it exists. Fails if a unit is not part of `registry`, if
    /// the registry and the catalog of the analysis disagree about a unit, if connected ports have
    /// different value types, or if a merge combines values that cannot be merged.
    pub fn new(patch: &AnalyzedPatch, registry: &UnitRegistry, env: ModuleEnv, factory: &dyn IoNodeFactory) -> Result<Self> {
        let (schedule, _) = planner::plan(patch, registry, env, factory, &Layout::default())?;
        Ok(Self { schedule, updates: None })
    }

    /// An engine for the audio thread, playing `patch`, and the editor that changes it from another thread.
    /// Fails as [`Engine::new`] does.
    pub fn editable<F: IoNodeFactory>(
        patch: &AnalyzedPatch,
        registry: UnitRegistry,
        env: ModuleEnv,
        factory: F,
    ) -> Result<(Self, Editor<F>)> {
        let (schedule, layout) = planner::plan(patch, &registry, env, &factory, &Layout::default())?;
        let (editor, updates) = Editor::new(registry, env, factory, layout);
        Ok((Self { schedule, updates: Some(updates) }, editor))
    }
}

impl KahunaPatch for Engine {
    /// One block of at most `max_buffer_size` frames. More frames panic, as they do in generated code.
    /// Changes the editor has sent are taken over before the block, without allocating or freeing.
    fn process(&mut self, frames: usize) {
        if let Some(updates) = &self.updates {
            updates.install(&mut self.schedule);
        }
        self.schedule.run(frames);
    }
}

/// An engine is handed to the audio thread.
const _: () = {
    const fn assert_send<T: Send>() {}
    assert_send::<Engine>();
};
