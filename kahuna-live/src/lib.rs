//! The host process of `kahuna-compiler live`: plays an instrument with the engine and changes its patch
//! while it plays.
//!
//! The compiler generates a small executable per instrument that holds the unit registry and the unit
//! catalog of the instrument's libraries and calls [`run_host`]. Changes arrive over the [`channel`], one
//! JSON message per line on stdin and stdout, or, for trying it out without the Studio, from the patch
//! file whenever it is saved.

pub mod channel;
mod session;
mod watch;

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use eyre::{ensure, eyre, Result, WrapErr};
use kahuna_core::dynamic::UnitRegistry;
use kahuna_core::ModuleEnv;
use kahuna_engine::Engine;
use kahuna_patch::analysis::AnalyzedPatch;
use kahuna_patch::catalog::StaticCatalog;
use kahuna_runtime::io_nodes::CpalIoNodeFactory;
use kahuna_runtime::{RunningInstrument, RuntimeConfig};

use crate::session::Session;

/// How many frames the runtime asks the engine to process at most per call.
const MAX_BUFFER_SIZE: usize = 2048;

/// Plays the instrument until the channel is closed or the user quits.
///
/// Command line: `<path to patch.json> [--watch]`. `catalog_json` is the catalog the compiler has written
/// for the units in `registry`.
pub fn run_host(catalog_json: &str, registry: UnitRegistry) -> ExitCode {
    match host(catalog_json, registry) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("Error: {error:#}");
            ExitCode::FAILURE
        }
    }
}

struct Arguments {
    patch_file: PathBuf,
    watch: bool,
}

fn host(catalog_json: &str, registry: UnitRegistry) -> Result<()> {
    let arguments = parse_arguments(std::env::args_os().skip(1))?;
    let catalog: StaticCatalog = serde_json::from_str(catalog_json).wrap_err("Cannot read the unit catalog")?;
    let (instrument, mut session, sample_rate) = start_instrument(catalog, registry)?;

    if arguments.watch {
        watch::follow(&arguments.patch_file, &instrument, &mut session);
        Ok(())
    } else {
        serve_channel(&arguments.patch_file, &instrument, &mut session, sample_rate)
    }
}

/// Opens the devices and plays an empty patch, which every patch after it changes.
fn start_instrument(
    catalog: StaticCatalog,
    registry: UnitRegistry,
) -> Result<(RunningInstrument, Session<CpalIoNodeFactory>, u32)> {
    let mut started = None;
    let instrument = kahuna_runtime::start(&RuntimeConfig::default(), MAX_BUFFER_SIZE, |sample_rate, max_buffer_size, factory| {
        let env = ModuleEnv { sample_rate, max_buffer_size };
        let empty = AnalyzedPatch { nodes: Vec::new() };
        let (engine, editor) =
            Engine::editable(&empty, registry, env, factory.clone()).expect("an empty patch needs no units");
        started = Some((editor, sample_rate));
        engine
    })?;
    let (editor, sample_rate) = started.ok_or_else(|| eyre!("the engine was not started"))?;
    Ok((instrument, Session::new(catalog, editor), sample_rate))
}

/// Tells the other side that the instrument runs, applies the patch of the instrument and then whatever
/// arrives on stdin.
fn serve_channel(
    patch_file: &Path,
    instrument: &RunningInstrument,
    session: &mut Session<CpalIoNodeFactory>,
    sample_rate: u32,
) -> Result<()> {
    let mut output = io::stdout().lock();
    channel::send(&mut output, &channel::Reply::Ready { sample_rate })?;
    channel::send(&mut output, &channel::Reply::of(session.apply_file(patch_file)))?;
    channel::serve(io::stdin().lock(), output, |request| match request {
        channel::Command::Patch(patch) => Some(session.apply(&patch)),
        channel::Command::Demo => {
            instrument.play_demo();
            None
        }
    })?;
    Ok(())
}

fn parse_arguments(arguments: impl Iterator<Item = OsString>) -> Result<Arguments> {
    let mut patch_file = None;
    let mut watch = false;
    for argument in arguments {
        if argument == "--watch" {
            watch = true;
        } else {
            ensure!(patch_file.is_none(), "unexpected argument {argument:?}");
            patch_file = Some(PathBuf::from(argument));
        }
    }
    let patch_file = patch_file.ok_or_else(|| eyre!("usage: <path to patch.json> [--watch]"))?;
    Ok(Arguments { patch_file, watch })
}
