//! Changes the patch of a running engine.
//!
//! The editor builds a new schedule on its own thread and sends it to the engine, which takes it over
//! between two blocks and sends the replaced one back, so that it is freed by the editor. Both queues hold
//! [`MAX_PENDING_UPDATES`] schedules, and the editor never has more than that on their way.

use std::sync::mpsc::{sync_channel, Receiver, SyncSender};

use eyre::{ensure, eyre, Result};
use kahuna_core::dynamic::UnitRegistry;
use kahuna_core::io_nodes::IoNodeFactory;
use kahuna_core::parameters::ParameterValue;
use kahuna_core::ModuleEnv;
use kahuna_patch::analysis::AnalyzedPatch;

use crate::layout::Layout;
use crate::parameters::Parameters;
use crate::planner;
use crate::schedule::Schedule;

/// How many changes can wait for the engine, or for the editor to free what they replaced.
pub const MAX_PENDING_UPDATES: usize = 8;

/// The control side of an engine, see [`crate::Engine::editable`].
pub struct Editor<F> {
    registry: UnitRegistry,
    env: ModuleEnv,
    factory: F,
    /// Where the nodes of the schedule sent last have their instances and outputs.
    layout: Layout,
    /// The parameters of the schedule sent last.
    parameters: Parameters,
    updates: SyncSender<Schedule>,
    retired: Receiver<Schedule>,
    /// Schedules sent whose replaced schedule has not come back.
    pending: usize,
}

/// The engine side of the queues.
pub(crate) struct Updates {
    updates: Receiver<Schedule>,
    retired: SyncSender<Schedule>,
}

impl<F: IoNodeFactory> Editor<F> {
    pub(crate) fn new(registry: UnitRegistry, env: ModuleEnv, factory: F, layout: Layout, parameters: Parameters) -> (Self, Updates) {
        let (update_sender, update_receiver) = sync_channel(MAX_PENDING_UPDATES);
        let (retired_sender, retired_receiver) = sync_channel(MAX_PENDING_UPDATES);
        let editor = Self {
            registry,
            env,
            factory,
            layout,
            parameters,
            updates: update_sender,
            retired: retired_receiver,
            pending: 0,
        };
        (editor, Updates { updates: update_receiver, retired: retired_sender })
    }

    /// Makes the engine play `patch` from its next block on. Nodes that were there before keep their
    /// instances and the values of their outputs; a node is the same as before if it has the same id and
    /// unit and is in the same regions with the same numbers of lanes (for a region, its own as well).
    ///
    /// A parameter that was there before with the same default keeps its value.
    ///
    /// On an error the engine goes on as before. Fails as [`crate::Engine::new`] does, if the engine no
    /// longer exists, or if it has not taken over the last [`MAX_PENDING_UPDATES`] changes.
    pub fn update(&mut self, patch: &AnalyzedPatch) -> Result<()> {
        self.free_retired();
        ensure!(
            self.pending < MAX_PENDING_UPDATES,
            "the engine has not taken over the last {MAX_PENDING_UPDATES} changes: is it running?"
        );
        let parameters = Parameters::of(patch, &self.registry);
        parameters.keep_values_of(&self.parameters);
        let (schedule, layout) =
            planner::plan(patch, &self.registry, self.env, &self.factory, &self.layout, parameters.values())?;
        self.updates.try_send(schedule).map_err(|_| eyre!("the engine no longer exists"))?;
        self.layout = layout;
        self.parameters = parameters;
        self.pending += 1;
        Ok(())
    }

    /// Sets a parameter of the patch of the last change, a number limited to its range. The engine plays
    /// with the value from its next block on. Fails for an unknown id and a value of the wrong kind.
    pub fn set_parameter(&self, id: &str, value: ParameterValue) -> Result<()> {
        self.parameters.set(id, value)
    }

    /// Drops the schedules the engine has replaced, and with them the instances of removed nodes.
    pub fn free_retired(&mut self) {
        let freed = self.retired.try_iter().count();
        self.pending -= freed;
    }
}

impl Updates {
    /// Takes over the waiting schedules in the order they were sent, since each one builds on the one
    /// before. Called by the engine, so this neither allocates nor frees.
    pub(crate) fn install(&self, current: &mut Schedule) {
        while let Ok(mut next) = self.updates.try_recv() {
            next.take_over(current);
            let replaced = std::mem::replace(current, next);
            // There is always room, see `Editor::pending`. Sending only fails once the editor is gone,
            // and the replaced schedule is then dropped here.
            let _ = self.retired.try_send(replaced);
        }
    }
}
