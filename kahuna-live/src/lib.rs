//! The host process of `kahuna-compiler live`: plays an instrument with the engine and changes its patch
//! while it plays.
//!
//! The compiler generates a small executable per instrument that holds the unit registry and the unit
//! catalog of the instrument's libraries and calls [`run_host`]. Changes arrive over the [`channel`], one
//! JSON message per line on stdin and stdout, or, for trying it out without the Studio, from the patch
//! file whenever it is saved.

pub mod channel;
mod meter;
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
use kahuna_runtime::{MidiPort, RunningInstrument, RuntimeConfig};

use crate::session::Session;

/// How many frames the runtime asks the engine to process at most per call.
const MAX_BUFFER_SIZE: usize = 2048;

/// Plays the instrument until the channel is closed or the user quits.
///
/// Command line: `<path to patch.json> [--watch]` and the devices to use: `--audio-output=<name>`,
/// `--audio-input=<name>`, `--midi-input=<name>`, `--midi-output=<name>`, `--no-midi-input`,
/// `--no-midi-output`. `catalog_json` is the catalog the compiler has written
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
    devices: RuntimeConfig,
}

fn host(catalog_json: &str, registry: UnitRegistry) -> Result<()> {
    let arguments = parse_arguments(std::env::args_os().skip(1))?;
    let catalog: StaticCatalog = serde_json::from_str(catalog_json).wrap_err("Cannot read the unit catalog")?;
    let (instrument, mut session, sample_rate) = start_instrument(&arguments.devices, catalog, registry)?;

    if arguments.watch {
        watch::follow(&arguments.patch_file, &instrument, &mut session);
        Ok(())
    } else {
        serve_channel(&arguments.patch_file, &instrument, &mut session, sample_rate)
    }
}

/// Opens the devices and plays an empty patch, which every patch after it changes.
fn start_instrument(
    devices: &RuntimeConfig,
    catalog: StaticCatalog,
    registry: UnitRegistry,
) -> Result<(RunningInstrument, Session<CpalIoNodeFactory>, u32)> {
    let mut started = None;
    let instrument = kahuna_runtime::start(devices, MAX_BUFFER_SIZE, |sample_rate, max_buffer_size, factory| {
        let env = ModuleEnv { sample_rate, max_buffer_size };
        let empty = AnalyzedPatch { nodes: Vec::new(), warnings: Vec::new(), ranges: Default::default(), parameters: Vec::new() };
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
    // Not locked for good: the meter writes to it, too.
    let mut output = io::stdout();
    channel::send(&mut output, &channel::Reply::Ready { sample_rate })?;
    channel::send(&mut output, &channel::Reply::of(session.apply_file(patch_file)))?;
    meter::report(instrument.io_meter(), io::stdout());
    channel::serve(io::stdin().lock(), output, |request| match request {
        channel::Command::Patch(patch) => Some(session.apply(&patch)),
        channel::Command::Parameter { id, value } => {
            // A knob sends many of these, so they have no reply.
            if let Err(error) = session.set_parameter(&id, value) {
                eprintln!("{error:#}");
            }
            None
        }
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
    let mut devices = RuntimeConfig::default();
    for argument in arguments {
        if argument == "--watch" {
            watch = true;
        } else if argument.to_str().is_some_and(|option| option.starts_with("--")) {
            select_device(&mut devices, &argument.to_string_lossy())?;
        } else {
            ensure!(patch_file.is_none(), "unexpected argument {argument:?}");
            patch_file = Some(PathBuf::from(argument));
        }
    }
    let patch_file = patch_file.ok_or_else(|| eyre!("usage: <path to patch.json> [--watch] [device options]"))?;
    Ok(Arguments { patch_file, watch, devices })
}

/// Takes one device option, `--<device>=<name>` or `--no-<MIDI device>`, into `devices`.
fn select_device(devices: &mut RuntimeConfig, option: &str) -> Result<()> {
    match option.split_once('=') {
        Some(("--audio-output", name)) => devices.audio_output = Some(name.to_string()),
        Some(("--audio-input", name)) => devices.audio_input = Some(name.to_string()),
        Some(("--midi-input", name)) => devices.midi_input = MidiPort::Named(name.to_string()),
        Some(("--midi-output", name)) => devices.midi_output = MidiPort::Named(name.to_string()),
        None if option == "--no-midi-input" => devices.midi_input = MidiPort::Disabled,
        None if option == "--no-midi-output" => devices.midi_output = MidiPort::Disabled,
        _ => return Err(eyre!("unknown option {option}")),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(arguments: &[&str]) -> Result<Arguments> {
        parse_arguments(arguments.iter().map(OsString::from))
    }

    #[test]
    fn without_device_options_the_default_devices_are_used() {
        let arguments = parse(&["patch.json"]).unwrap();

        assert_eq!(arguments.devices, RuntimeConfig::default());
        assert!(!arguments.watch);
    }

    #[test]
    fn each_device_can_be_named() {
        let arguments = parse(&[
            "patch.json",
            "--audio-output=Speakers",
            "--audio-input=Line = 1",
            "--midi-input=Keys",
            "--midi-output=--synth",
        ])
        .unwrap();

        assert_eq!(
            arguments.devices,
            RuntimeConfig {
                audio_output: Some("Speakers".into()),
                audio_input: Some("Line = 1".into()),
                midi_input: MidiPort::Named("Keys".into()),
                midi_output: MidiPort::Named("--synth".into()),
            }
        );
    }

    #[test]
    fn midi_can_be_turned_off() {
        let devices = parse(&["patch.json", "--no-midi-input", "--no-midi-output"]).unwrap().devices;

        assert_eq!((devices.midi_input, devices.midi_output), (MidiPort::Disabled, MidiPort::Disabled));
    }

    #[test]
    fn an_unknown_option_is_an_error() {
        assert!(parse(&["patch.json", "--no-audio-output"]).is_err());
    }
}
