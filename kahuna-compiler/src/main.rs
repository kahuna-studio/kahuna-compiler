use std::io;
use std::path::PathBuf;

use clap::{Args, Parser, Subcommand};
use eyre::{eyre, Result, WrapErr};
use std::process::{Command as Process, ExitCode};
use kahuna_compiler::api::{patch_schema, write_library_manifest};
use kahuna_compiler::database::CompilerDatabase;
use kahuna_compiler::inputs::{load_workspace, INSTRUMENT_FILE};
use kahuna_compiler::pipeline::{analyze_patch, build_instrument, build_live_host, describe_catalog, BuildTarget, CATALOG_DIR, GENERATED_DIR, LIVE_DIR, PATCH_FILE};
use kahuna_compiler::runner::run;
use notify_debouncer_mini::notify::RecursiveMode;
use std::sync::mpsc;

/// Compiles Kahuna instruments.
///
/// An instrument is a directory with `instrument.toml` and `patch.json`. Compiling it generates a
/// Rust project in `.kahuna/rust/` inside that directory and builds it into an executable or plugins in
/// `.kahuna/bin/`; `.kahuna/` is disposable and not meant to be committed.
#[derive(Parser)]
#[command(version, about)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Builds an instrument into an executable or plugins, via a Rust project in <instrument_dir>/.kahuna/rust
    ///
    /// Reads instrument.toml and patch.json, checks the patch against the units of kahuna-std,
    /// writes the project (Cargo.toml, src/lib.rs, src/patch.rs, src/main.rs) and runs
    /// `cargo build --release` on it; cargo's output is shown while it runs. The executable is
    /// copied to <instrument_dir>/.kahuna/bin/<handle>, plugins are bundled there as <handle>.clap
    /// and <handle>.vst3. Whatever an earlier build left in the project
    /// is removed first, except cargo's target/ and Cargo.lock; the results of an earlier build
    /// stay when the build fails. An instrument without a .gitignore gets one that ignores
    /// .kahuna/. Uses the cargo in the CARGO environment variable, or else the one on the PATH.
    Build {
        /// Directory containing instrument.toml and patch.json
        instrument_dir: PathBuf,

        /// What to build; repeat it for several
        #[arg(long = "target", value_name = "TARGET", default_value = "standalone")]
        targets: Vec<BuildTarget>,

        /// Directory for the generated files instead of <instrument_dir>/.kahuna
        #[arg(long)]
        output_dir: Option<PathBuf>,
    },
    /// Plays an instrument and changes its patch while it plays
    ///
    /// Builds a host with all units of kahuna-std in <instrument_dir>/.kahuna/live and runs it on the
    /// given devices, else on the system's default audio devices and first MIDI ports. It plays patch.json and then takes changes as JSON messages,
    /// one per line, on stdin, and answers on stdout (see docs/live.md). The first build takes a while;
    /// cargo's output goes to stderr.
    Live {
        /// Directory containing instrument.toml and patch.json
        instrument_dir: PathBuf,

        /// Apply patch.json whenever it is saved, instead of taking messages
        #[arg(long)]
        watch: bool,

        /// Directory for the generated files instead of <instrument_dir>/.kahuna/live
        #[arg(long)]
        output_dir: Option<PathBuf>,

        #[command(flatten)]
        devices: DeviceArguments,
    },
    /// Prints the units, interfaces and merges a patch of the instrument can be made of, as JSON
    ///
    /// Reads instrument.toml only, not patch.json (see docs/catalog.md).
    Catalog {
        /// Directory containing instrument.toml
        instrument_dir: PathBuf,

        /// Directory for the generated files instead of <instrument_dir>/.kahuna/catalog
        #[arg(long)]
        output_dir: Option<PathBuf>,
    },
    /// Checks a patch from stdin against the instrument and prints its errors as JSON
    ///
    /// Reads instrument.toml and, from stdin, the text of a patch.json, which need not be saved. Prints an
    /// array of diagnostics (errors and warnings), empty if there is nothing to report, and writes nothing into the instrument directory
    /// (see docs/analyze.md).
    Analyze {
        /// Directory containing instrument.toml
        instrument_dir: PathBuf,

        /// Print an object with the diagnostics and the values that can arrive at each port
        #[arg(long)]
        ranges: bool,
    },
    /// Checks an instrument and checks it again whenever its files change
    Watch {
        /// Directory containing instrument.toml
        instrument_dir: PathBuf,
    },
    /// Prints the JSON Schema of patch.json
    ///
    /// Add `"$schema": "<path to the printed file>"` to a patch.json for validation in editors.
    Schema,
    /// Writes kahuna-library.json for a unit library by reading its source, without compiling it
    Manifest {
        /// Directory containing the library's Cargo.toml
        library_dir: PathBuf,
    },
}

/// The devices `live` plays on, each named exactly as the system names it.
#[derive(Args, Default)]
struct DeviceArguments {
    /// Audio output device instead of the system default
    #[arg(long, value_name = "NAME")]
    audio_output: Option<String>,

    /// Audio input device instead of the system default
    #[arg(long, value_name = "NAME")]
    audio_input: Option<String>,

    /// MIDI input port instead of the first one
    #[arg(long, value_name = "NAME", conflicts_with = "no_midi_input")]
    midi_input: Option<String>,

    /// MIDI output port instead of the first one
    #[arg(long, value_name = "NAME", conflicts_with = "no_midi_output")]
    midi_output: Option<String>,

    /// Receive no MIDI
    #[arg(long)]
    no_midi_input: bool,

    /// Send no MIDI
    #[arg(long)]
    no_midi_output: bool,
}

impl DeviceArguments {
    /// The options for the host, which takes them under the same names.
    fn host_options(&self) -> Vec<String> {
        let named = [
            ("--audio-output", &self.audio_output),
            ("--audio-input", &self.audio_input),
            ("--midi-input", &self.midi_input),
            ("--midi-output", &self.midi_output),
        ];
        let disabled = [("--no-midi-input", self.no_midi_input), ("--no-midi-output", self.no_midi_output)];

        named
            .into_iter()
            .filter_map(|(option, name)| name.as_ref().map(|name| format!("{option}={name}")))
            .chain(disabled.into_iter().filter(|(_, set)| *set).map(|(option, _)| option.to_string()))
            .collect()
    }
}

fn main() -> ExitCode {
    match run_command(Cli::parse().command) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("Error: {error:#}");
            ExitCode::FAILURE
        }
    }
}

fn run_command(command: Command) -> Result<()> {
    match command {
        Command::Build { instrument_dir, targets, output_dir } => build(instrument_dir, targets, output_dir),
        Command::Live { instrument_dir, watch, output_dir, devices } => live(instrument_dir, watch, output_dir, devices),
        Command::Catalog { instrument_dir, output_dir } => catalog(instrument_dir, output_dir),
        Command::Analyze { instrument_dir, ranges } => analyze(instrument_dir, ranges),
        Command::Watch { instrument_dir } => compile_and_watch(instrument_dir),
        Command::Schema => {
            println!("{}", serde_json::to_string_pretty(&patch_schema())?);
            Ok(())
        }
        Command::Manifest { library_dir } => {
            let path = write_library_manifest(&library_dir)?;
            println!("✓ Wrote {}", path.display());
            Ok(())
        }
    }
}

fn build(instrument_dir: PathBuf, targets: Vec<BuildTarget>, output_dir: Option<PathBuf>) -> Result<()> {
    let instrument_dir = resolve_base_dir(instrument_dir)?;
    let output_dir = output_dir.unwrap_or_else(|| instrument_dir.join(GENERATED_DIR));

    let report = build_instrument(&instrument_dir, &output_dir, &targets)?;

    for warning in &report.unsupported_units {
        eprintln!("warning: {warning}");
    }
    for warning in &report.warnings {
        eprintln!("{warning}");
    }
    for artifact in &report.artifacts {
        println!("✓ Built '{}': {}", report.instrument_handle, artifact.path.display());
        match artifact.target {
            BuildTarget::Standalone => println!("Run it with: {}", artifact.path.display()),
            BuildTarget::Clap => println!("Copy it into the CLAP plugin folder of your system"),
            BuildTarget::Vst3 => println!("Copy it into the VST3 plugin folder of your system"),
        }
    }
    Ok(())
}

/// Only the JSON goes to stdout: tools read it.
fn catalog(instrument_dir: PathBuf, output_dir: Option<PathBuf>) -> Result<()> {
    let instrument_dir = resolve_base_dir(instrument_dir)?;
    let output_dir = output_dir.unwrap_or_else(|| instrument_dir.join(GENERATED_DIR).join(CATALOG_DIR));

    let description = describe_catalog(&instrument_dir, &output_dir)?;
    println!("{}", serde_json::to_string_pretty(&description)?);
    Ok(())
}

/// A patch with errors is a successful analysis: the exit status tells whether it could be checked.
fn analyze(instrument_dir: PathBuf, ranges: bool) -> Result<()> {
    let instrument_dir = resolve_base_dir(instrument_dir)?;
    let patch = io::read_to_string(io::stdin()).wrap_err("Cannot read the patch from stdin")?;

    let report = analyze_patch(&instrument_dir, &patch)?;
    let output = if ranges { serde_json::to_string_pretty(&report)? } else { serde_json::to_string_pretty(&report.diagnostics)? };
    println!("{output}");
    Ok(())
}

/// Nothing is printed to stdout here: it belongs to the host's message channel.
fn live(instrument_dir: PathBuf, watch: bool, output_dir: Option<PathBuf>, devices: DeviceArguments) -> Result<()> {
    let instrument_dir = resolve_base_dir(instrument_dir)?;
    let output_dir = output_dir.unwrap_or_else(|| instrument_dir.join(GENERATED_DIR).join(LIVE_DIR));

    let host = build_live_host(&instrument_dir, &output_dir)?;
    for warning in &host.unsupported_units {
        eprintln!("warning: {warning}");
    }

    let status = Process::new(&host.executable)
        .arg(instrument_dir.join(PATCH_FILE))
        .args(watch.then_some("--watch"))
        .args(devices.host_options())
        .status()
        .wrap_err_with(|| format!("Cannot run {}", host.executable.display()))?;
    if !status.success() {
        return Err(eyre!("the live host of '{}' stopped: {status}", host.instrument_handle));
    }
    Ok(())
}

fn compile_and_watch(instrument_dir: PathBuf) -> Result<()> {
    let base_dir = resolve_base_dir(instrument_dir)?;

    let (tx, rx) = mpsc::channel();
    let mut db = CompilerDatabase::new(tx)?;
    let workspace = load_workspace(&db, &base_dir)?;

    // Only files directly inside base_dir are inputs for now.
    // Switch to Recursive once modules/UI sources become inputs.
    db.watch(&base_dir, RecursiveMode::NonRecursive)?;

    run(&mut db, workspace, &base_dir, &rx)
}

fn resolve_base_dir(dir: PathBuf) -> Result<PathBuf> {
    let base_dir = dir
      .canonicalize()
      .wrap_err_with(|| format!("Cannot access directory: {}", dir.display()))?;

    if !base_dir.is_dir() {
        return Err(eyre!("Not a directory: {}", base_dir.display()));
    }

    let instrument_file = base_dir.join(INSTRUMENT_FILE);
    if !instrument_file.is_file() {
        return Err(eyre!(
            "Expected '{INSTRUMENT_FILE}' in {}, but it was not found",
            base_dir.display()
        ));
    }

    Ok(base_dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host_options(arguments: &[&str]) -> Result<Vec<String>, clap::Error> {
        let cli = Cli::try_parse_from(["kahuna-compiler", "live", "instrument"].iter().chain(arguments))?;
        match cli.command {
            Command::Live { devices, .. } => Ok(devices.host_options()),
            _ => unreachable!("the command line starts with live"),
        }
    }

    #[test]
    fn the_device_options_are_passed_on_to_the_host() {
        let options = host_options(&["--audio-output", "USB Audio", "--midi-input=Keys", "--no-midi-output"]).unwrap();

        assert_eq!(options, ["--audio-output=USB Audio", "--midi-input=Keys", "--no-midi-output"]);
    }

    #[test]
    fn a_midi_port_cannot_be_named_and_turned_off() {
        assert!(host_options(&["--midi-input", "Keys", "--no-midi-input"]).is_err());
    }
}
