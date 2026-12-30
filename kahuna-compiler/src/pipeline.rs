//! The compiler's steps in order, from an instrument directory to generated source.

use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use eyre::{ensure, eyre, Result, WrapErr};

use crate::compilation_steps::catalog_description::catalog_description::{describe_libraries, CatalogDescription};
use crate::compilation_steps::cargo_runner::cargo_runner::{build_products, build_release, cargo_program, Build, Products};
use crate::compilation_steps::output_files::output_files::{ensure_gitignore, install_executable};
use crate::compilation_steps::crate_writer::crate_writer::{clean_project, crate_dir, host_package_name, plugin_package_name, write_crate, write_host_crate, write_plugin_crate, PluginInterfaces, PLUGIN_DIR};
use crate::compilation_steps::plugin_bundle::plugin_bundle::{install_plugin, Platform, PluginFormat};
use crate::compilation_steps::registry_generator::registry_generator::generate_registry_source;
use kahuna_patch::instrument::InstrumentMetadata;
use semver::Version;
use crate::compilation_steps::library_resolver::library_resolver::{resolve_libraries, ResolvedLibraries};
use crate::compilation_steps::patch_code_generator::patch_code_generator::generate_patch_source;
use kahuna_patch::analysis::analyze;
use kahuna_patch::ranges::PortRanges;
use kahuna_patch::catalog::StaticCatalog;
use kahuna_patch::diagnostics::{Diagnostic, Diagnostics};
use kahuna_patch::patch_graph::{InterfaceKind, Node, PatchGraph};

/// The file in the instrument directory that holds the patch.
pub const PATCH_FILE: &str = "patch.json";

/// Where generated files go by default: a disposable directory inside the instrument directory.
pub const GENERATED_DIR: &str = ".kahuna";


#[derive(Debug)]
pub struct GeneratedPatch {
  /// The instrument handle from instrument.toml.
  pub instrument_handle: String,
  /// The contents of `patch.rs`.
  pub source: String,
  /// Units patches can't use yet, with the reason. Warnings, not errors.
  pub unsupported_units: Vec<String>,
  /// Warnings about the patch.
  pub warnings: Vec<Diagnostic>,
}

#[derive(Debug)]
pub struct GeneratedCrate {
  /// The instrument handle from instrument.toml.
  pub instrument_handle: String,
  /// `{output_dir}/rust`: a crate that `cargo build` can build.
  pub crate_dir: PathBuf,
  /// Units patches can't use yet, with the reason. Warnings, not errors.
  pub unsupported_units: Vec<String>,
  /// Warnings about the patch.
  pub warnings: Vec<Diagnostic>,
}

/// Where the files of `describe_catalog` go, inside `GENERATED_DIR`, apart from those of `build` and `live`.
pub const CATALOG_DIR: &str = "catalog";

/// Reads `instrument.toml` and describes what the patch of the instrument can be made of. The patch is
/// not read, so this also works while it is missing or has errors.
pub fn describe_catalog(instrument_dir: &Path, output_dir: &Path) -> Result<CatalogDescription> {
  let metadata = read_metadata(instrument_dir)?;
  clean_project(&crate_dir(output_dir))?;
  let resolved = resolve_libraries(&metadata, output_dir)?;
  if is_inside_default_dir(instrument_dir, output_dir) {
    ensure_gitignore(instrument_dir)?;
  }
  Ok(describe_libraries(&resolved))
}

/// What `analyze` finds out about a patch.
#[derive(Debug, serde::Serialize)]
pub struct AnalysisReport {
  /// Everything that is wrong or questionable about the patch; empty for a patch with nothing to report.
  pub diagnostics: Diagnostics,
  /// The values that can arrive at the ports; empty for a patch with errors.
  pub ranges: PortRanges,
}

/// Checks `patch`, the text of a `patch.json`, against the units of the instrument, and derives the ranges of
/// its ports. It reads `instrument.toml` but not `patch.json` and writes nothing into the instrument
/// directory. An error means the patch could not be checked.
pub fn analyze_patch(instrument_dir: &Path, patch: &str) -> Result<AnalysisReport> {
  let without_ranges = |diagnostics| AnalysisReport { diagnostics, ranges: PortRanges::default() };
  let metadata = read_metadata(instrument_dir)?;
  let graph = match patch.parse::<PatchGraph>() {
    Ok(graph) => graph,
    Err(diagnostics) => return Ok(without_ranges(diagnostics)),
  };
  let scratch = ScratchDir::new("analyze");
  let resolved = resolve_libraries(&metadata, &scratch.path)?;
  Ok(match analyze(&graph, &resolved.catalog) {
    Ok(analyzed) => AnalysisReport { diagnostics: Diagnostics(analyzed.warnings), ranges: analyzed.ranges },
    Err(diagnostics) => without_ranges(diagnostics),
  })
}

#[derive(Debug)]
pub struct LoadedInstrument {
  /// The instrument handle from instrument.toml.
  pub instrument_handle: String,
  pub graph: PatchGraph,
  /// The units the patch can use.
  pub catalog: StaticCatalog,
  /// Units patches can't use yet, with the reason. Warnings, not errors.
  pub unsupported_units: Vec<String>,
}

/// Reads the patch of an instrument and builds its unit catalog, without generating code: what a backend
/// that runs the patch needs for `kahuna_patch::analysis::analyze`. It treats `output_dir` like
/// `generate_instrument_patch`. The patch is parsed, not validated.
pub fn load_instrument(instrument_dir: &Path, output_dir: &Path) -> Result<LoadedInstrument> {
  let inputs = read_inputs(instrument_dir, output_dir)?;
  Ok(LoadedInstrument {
    instrument_handle: inputs.metadata.handle,
    graph: inputs.graph,
    catalog: inputs.resolved.catalog,
    unsupported_units: inputs.resolved.unsupported_units,
  })
}

/// Reads `instrument.toml` and `patch.json` from the instrument directory, builds the unit catalog,
/// validates the patch against it, and returns the generated `patch.rs`.
///
/// Inputs that cannot be read or parsed leave `output_dir` untouched. Otherwise the generated
/// project in `output_dir/rust/` is emptied, and only its `Cargo.toml` and `src/lib.rs` are written,
/// which `cargo metadata` needs to locate the libraries; the next build removes them.
pub fn generate_instrument_patch(instrument_dir: &Path, output_dir: &Path) -> Result<GeneratedPatch> {
  let compiled = compile_patch(instrument_dir, output_dir)?;
  Ok(GeneratedPatch {
    instrument_handle: compiled.metadata.handle,
    source: compiled.source,
    unsupported_units: compiled.resolved.unsupported_units,
    warnings: compiled.warnings,
  })
}

/// Everything `generate_instrument_patch` does, and then writes the complete crate to
/// `{output_dir}/rust/`: `Cargo.toml`, `src/lib.rs`, `src/patch.rs` and `src/main.rs`.
/// Every build starts from a clean project: what an earlier build left in `rust/` is removed,
/// except cargo's `target/` and `Cargo.lock`.
pub fn generate_instrument_crate(instrument_dir: &Path, output_dir: &Path) -> Result<GeneratedCrate> {
  let compiled = compile_patch(instrument_dir, output_dir)?;
  let crate_dir = crate_dir(output_dir);
  write_crate(&crate_dir, &compiled.metadata, &compiled.resolved.dependencies, &compiled.source)?;
  Ok(GeneratedCrate {
    instrument_handle: compiled.metadata.handle,
    crate_dir,
    unsupported_units: compiled.resolved.unsupported_units,
    warnings: compiled.warnings,
  })
}

/// Where the files of the live host go, inside `GENERATED_DIR`: apart from those of `build`, so that
/// neither removes the other's.
pub const LIVE_DIR: &str = "live";

#[derive(Debug)]
pub struct LiveHost {
  /// The instrument handle from instrument.toml.
  pub instrument_handle: String,
  /// The executable in cargo's `target/` directory, see `kahuna_live::run_host` for its command line.
  pub executable: PathBuf,
  /// Units patches can't use yet, with the reason. Warnings, not errors.
  pub unsupported_units: Vec<String>,
}

/// Generates and builds the host that plays an instrument while its patch changes, in
/// `{output_dir}/rust/`. It reads `instrument.toml` only: the host reads the patch when it runs, so a
/// patch with errors can be opened and fixed.
pub fn build_live_host(instrument_dir: &Path, output_dir: &Path) -> Result<LiveHost> {
  let metadata = read_metadata(instrument_dir)?;
  let crate_dir = crate_dir(output_dir);
  clean_project(&crate_dir)?;
  let resolved = resolve_libraries(&metadata, output_dir)?;
  let registry = generate_registry_source(&resolved.catalog)?;
  let catalog = serde_json::to_value(&resolved.catalog)?.to_string();
  write_host_crate(&crate_dir, &metadata, &resolved.dependencies, &registry, &catalog)?;

  if is_inside_default_dir(instrument_dir, output_dir) {
    ensure_gitignore(instrument_dir)?;
  }
  let executable = build_release(&cargo_program(), &crate_dir, &host_package_name(&metadata))
    .wrap_err_with(|| format!("Cannot build the live host of '{}' in {}", metadata.handle, crate_dir.display()))?;
  Ok(LiveHost {
    instrument_handle: metadata.handle,
    executable,
    unsupported_units: resolved.unsupported_units,
  })
}

/// A directory of its own in the system's temporary directory, removed when dropped.
struct ScratchDir {
  path: PathBuf,
}

impl ScratchDir {
  fn new(purpose: &str) -> Self {
    static COUNT: AtomicUsize = AtomicUsize::new(0);
    let unique = format!("{}-{}", std::process::id(), COUNT.fetch_add(1, Ordering::Relaxed));
    Self { path: std::env::temp_dir().join(format!("kahuna-{purpose}-{unique}")) }
  }
}

impl Drop for ScratchDir {
  fn drop(&mut self) {
    // a leftover in the temporary directory is not worth failing for
    let _ = fs::remove_dir_all(&self.path);
  }
}

fn is_inside_default_dir(instrument_dir: &Path, output_dir: &Path) -> bool {
  let default = instrument_dir.join(GENERATED_DIR).canonicalize();
  let output = output_dir.canonicalize();
  matches!((default, output), (Ok(default), Ok(output)) if output.starts_with(&default))
}

/// What `build_instrument` can make of an instrument.
#[derive(Debug, Clone, Copy, PartialEq, clap::ValueEnum)]
pub enum BuildTarget {
  /// An executable with its own audio and MIDI connection
  Standalone,
  /// A CLAP plugin
  Clap,
  /// A VST3 plugin
  Vst3,
}

impl BuildTarget {
  fn plugin_format(self) -> Option<PluginFormat> {
    match self {
      BuildTarget::Standalone => None,
      BuildTarget::Clap => Some(PluginFormat::Clap),
      BuildTarget::Vst3 => Some(PluginFormat::Vst3),
    }
  }
}

/// A finished result of a build in `{output_dir}/bin/`.
#[derive(Debug, PartialEq)]
pub struct Artifact {
  pub target: BuildTarget,
  /// The executable or the plugin; a plugin can be a directory.
  pub path: PathBuf,
}

#[derive(Debug)]
pub struct BuildReport {
  /// The instrument handle from instrument.toml.
  pub instrument_handle: String,
  /// `{output_dir}/rust`: the generated crate.
  pub crate_dir: PathBuf,
  /// One for each requested target.
  pub artifacts: Vec<Artifact>,
  /// Units patches can't use yet, with the reason. Warnings, not errors.
  pub unsupported_units: Vec<String>,
  /// Warnings about the patch.
  pub warnings: Vec<Diagnostic>,
}

/// Generates the crate with `generate_instrument_crate`, for plugin targets adds the plugin crate, builds
/// with `cargo build --release` and puts what `targets` ask for into `{output_dir}/bin/`. Cargo's progress
/// and compiler messages go to stderr while it runs. When the build fails, the error says where the
/// generated code is, because that is what the compiler messages refer to, and the results of an earlier
/// build stay.
///
/// An instrument that generates into the default `{instrument_dir}/.kahuna` and has no `.gitignore`
/// gets one that ignores `.kahuna/`; an existing `.gitignore` is left alone.
pub fn build_instrument(instrument_dir: &Path, output_dir: &Path, targets: &[BuildTarget]) -> Result<BuildReport> {
  build_instrument_with_cargo(&cargo_program(), instrument_dir, output_dir, targets)
}

fn build_instrument_with_cargo(cargo: &OsStr, instrument_dir: &Path, output_dir: &Path, targets: &[BuildTarget]) -> Result<BuildReport> {
  let targets = without_repetitions(targets);
  ensure!(!targets.is_empty(), "There is no target to build");
  let compiled = compile_patch(instrument_dir, output_dir)?;
  let metadata = &compiled.metadata;
  let crate_dir = crate_dir(output_dir);
  write_crate(&crate_dir, metadata, &compiled.resolved.dependencies, &compiled.source)?;
  let builds_plugin = targets.iter().any(|target| target.plugin_format().is_some());
  if builds_plugin {
    write_plugin_crate(&crate_dir, metadata, compiled.interfaces)?;
  }

  let output_dir = output_dir.canonicalize().wrap_err_with(|| format!("Cannot access {}", output_dir.display()))?;
  if is_default_output_dir(instrument_dir, &output_dir) {
    ensure_gitignore(instrument_dir)?;
  }
  let products = compile_with_cargo(cargo, &crate_dir, metadata, &targets).wrap_err_with(|| {
    format!(
      "Cannot build '{}': cargo failed on the generated crate. Errors refer to {}, generated from {}",
      metadata.handle,
      crate_dir.join("src/patch.rs").display(),
      instrument_dir.join(PATCH_FILE).display()
    )
  })?;
  let artifacts = targets
    .iter()
    .map(|&target| install(&products, &output_dir, metadata, target))
    .collect::<Result<_>>()?;
  Ok(BuildReport {
    instrument_handle: compiled.metadata.handle,
    crate_dir,
    artifacts,
    unsupported_units: compiled.resolved.unsupported_units,
    warnings: compiled.warnings,
  })
}

/// The targets in the order they were first named.
fn without_repetitions(targets: &[BuildTarget]) -> Vec<BuildTarget> {
  let mut unique = Vec::new();
  for &target in targets {
    if !unique.contains(&target) {
      unique.push(target);
    }
  }
  unique
}

/// Runs cargo once for all targets, on the plugin crate alone when no executable is wanted.
fn compile_with_cargo(cargo: &OsStr, crate_dir: &Path, metadata: &InstrumentMetadata, targets: &[BuildTarget]) -> Result<Products> {
  let standalone = targets.contains(&BuildTarget::Standalone);
  let plugin = targets.iter().any(|target| target.plugin_format().is_some());
  let plugin_dir = crate_dir.join(PLUGIN_DIR);
  let plugin_package = plugin_package_name(metadata);
  let build = Build {
    crate_dir: if standalone { crate_dir } else { &plugin_dir },
    whole_workspace: standalone && plugin,
    executable: standalone.then_some(metadata.handle.as_str()),
    library: plugin.then_some(plugin_package.as_str()),
  };
  build_products(cargo, build)
}

fn install(products: &Products, output_dir: &Path, metadata: &InstrumentMetadata, target: BuildTarget) -> Result<Artifact> {
  let built = |path: &Option<PathBuf>| path.clone().ok_or_else(|| eyre!("cargo has not built what {target:?} needs"));
  let path = match target.plugin_format() {
    None => install_executable(&built(&products.executable)?, output_dir, &metadata.handle)?,
    Some(format) => install_plugin(&built(&products.library)?, output_dir, metadata, format, Platform::host())?,
  };
  Ok(Artifact { target, path })
}

fn is_default_output_dir(instrument_dir: &Path, output_dir: &Path) -> bool {
  instrument_dir.join(GENERATED_DIR).canonicalize().is_ok_and(|default| default == output_dir)
}

struct CompiledPatch {
  metadata: InstrumentMetadata,
  source: String,
  interfaces: PluginInterfaces,
  resolved: ResolvedLibraries,
  warnings: Vec<Diagnostic>,
}

fn compile_patch(instrument_dir: &Path, output_dir: &Path) -> Result<CompiledPatch> {
  let Inputs { metadata, graph, resolved } = read_inputs(instrument_dir, output_dir)?;
  let cannot_compile = || format!("Cannot compile {}", instrument_dir.join(PATCH_FILE).display());
  let analyzed = analyze(&graph, &resolved.catalog).wrap_err_with(cannot_compile)?;
  let source = generate_patch_source(&analyzed).wrap_err_with(cannot_compile)?;
  Ok(CompiledPatch { metadata, source, interfaces: plugin_interfaces(&graph), warnings: analyzed.warnings, resolved })
}

/// Interfaces are never inside a region, so the nodes of the patch itself are all there are.
fn plugin_interfaces(graph: &PatchGraph) -> PluginInterfaces {
  let has = |kind| graph.nodes.iter().any(|node| matches!(node, Node::Interface { interface, .. } if *interface == kind));
  PluginInterfaces {
    midi_input: has(InterfaceKind::MidiIn),
    midi_output: has(InterfaceKind::MidiOut),
    audio_input: has(InterfaceKind::AudioIn),
  }
}

struct Inputs {
  metadata: InstrumentMetadata,
  graph: PatchGraph,
  resolved: ResolvedLibraries,
}

fn read_inputs(instrument_dir: &Path, output_dir: &Path) -> Result<Inputs> {
  let metadata = read_metadata(instrument_dir)?;
  let graph = read_patch_graph(&instrument_dir.join(PATCH_FILE))?;

  // inputs are read and parsed: from here on the output directory is ours to change
  clean_project(&crate_dir(output_dir))?;
  let resolved = resolve_libraries(&metadata, output_dir)?;
  Ok(Inputs { metadata, graph, resolved })
}

/// Reads `instrument.toml` and rejects an instrument that requires another version of Kahuna.
fn read_metadata(instrument_dir: &Path) -> Result<InstrumentMetadata> {
  InstrumentMetadata::from_dir_for_toolchain(instrument_dir, &toolchain_version()?)
}

/// Compiler, runtime and engine are versioned together; the compiler's version stands for all.
fn toolchain_version() -> Result<Version> {
  Version::parse(env!("CARGO_PKG_VERSION")).wrap_err("The compiler has no valid version")
}

fn read_patch_graph(path: &Path) -> Result<PatchGraph> {
  let contents = fs::read_to_string(path).wrap_err_with(|| format!("Cannot read {}", path.display()))?;
  contents.parse().wrap_err_with(|| format!("Cannot parse {}", path.display()))
}

#[cfg(test)]
mod tests {
  use super::*;
  use kahuna_patch::instrument::INSTRUMENT_FILE;
  use crate::compilation_steps::crate_writer::crate_writer::GENERATED_NOTICE;

  fn golden_synth() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/instruments/golden-synth")
  }

  fn output_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("kahuna-pipeline-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    dir
  }

  /// A copy of the golden instrument whose patch has been changed by `edit`.
  fn golden_synth_with_patch(name: &str, edit: impl Fn(&str) -> String) -> PathBuf {
    let dir = output_dir(&format!("{name}-instrument"));
    fs::create_dir_all(&dir).unwrap();
    fs::copy(golden_synth().join(INSTRUMENT_FILE), dir.join(INSTRUMENT_FILE)).unwrap();
    let patch = fs::read_to_string(golden_synth().join(PATCH_FILE)).unwrap();
    fs::write(dir.join(PATCH_FILE), edit(&patch)).unwrap();
    dir
  }

  /// prettyplease wraps long lines and then adds trailing commas, so compare without both.
  fn contains_code(source: &str, snippet: &str) -> bool {
    let strip = |text: &str| text.chars().filter(|c| !c.is_whitespace()).collect::<String>().replace(",)", ")");
    strip(source).contains(&strip(snippet))
  }

  #[test]
  fn generates_the_golden_patch() {
    let generated = generate_instrument_patch(&golden_synth(), &output_dir("golden")).unwrap();

    assert_eq!(generated.instrument_handle, "golden-synth");
    let source = &generated.source;
    assert!(contains_code(source, "for lane in 0..self.poly_0_lanes"), "{source}");
    assert!(contains_code(source, "self.state.merge_0__out[..frames].fill(Default::default())"), "{source}");
    assert!(contains_code(source, "self.audio_out_0.process"), "{source}");
    assert!(contains_code(source, "kahuna_std::value_operators::arithmetic::multiply("), "{source}");
    assert!(
      contains_code(source, "<kahuna_std::modules::adsr_envelope::AdsrEnvelope as kahuna_core::KahunaModule>::Inputs::new("),
      "{source}"
    );
  }

  #[test]
  fn reports_unknown_units_with_node_id() {
    let instrument_dir = golden_synth_with_patch("unknown-unit", |patch| {
      patch.replace("kahuna-std/sine", "kahuna-std/does-not-exist")
    });

    let error = generate_instrument_patch(&instrument_dir, &output_dir("unknown-unit")).unwrap_err();

    let message = format!("{error:#}");
    assert!(message.contains("sine_0") && message.contains("kahuna-std/does-not-exist"), "{message}");
    assert!(message.contains("patch.json"), "{message}");
  }

  #[test]
  fn names_the_node_of_an_unparsable_patch_and_writes_nothing() {
    let instrument_dir = golden_synth_with_patch("bad-kind", |patch| patch.replace("\"kind\": \"merge\"", "\"kind\": \"blend\""));
    let output_dir = output_dir("bad-kind");

    let error = generate_instrument_patch(&instrument_dir, &output_dir).unwrap_err();

    let message = format!("{error:#}");
    assert!(message.contains("node 'merge_0'") && message.contains("blend"), "{message}");
    assert!(!output_dir.exists(), "output dir must stay untouched");
  }

  #[test]
  fn writes_the_complete_crate_for_the_golden_instrument() {
    let output_dir = output_dir("crate");

    let generated = generate_instrument_crate(&golden_synth(), &output_dir).unwrap();

    assert_eq!(generated.instrument_handle, "golden-synth");
    assert_eq!(generated.crate_dir, output_dir.join("rust"));
    for file in ["Cargo.toml", "src/lib.rs", "src/patch.rs", "src/main.rs"] {
      let contents = fs::read_to_string(generated.crate_dir.join(file)).unwrap();
      assert!(contents.starts_with(&format!("{} {}", if file.ends_with(".toml") { "#" } else { "//" }, GENERATED_NOTICE)), "{file}");
    }
    let patch = fs::read_to_string(generated.crate_dir.join("src/patch.rs")).unwrap();
    assert!(contains_code(&patch, "self.audio_out_0.process"), "{patch}");
    let main = fs::read_to_string(generated.crate_dir.join("src/main.rs")).unwrap();
    assert!(main.contains("use golden_synth::patch::Patch;"), "{main}");
  }

  #[test]
  fn building_again_starts_clean_and_keeps_only_the_build_cache_and_the_lock_file() {
    let output_dir = output_dir("rebuild");
    let crate_dir = generate_instrument_crate(&golden_synth(), &output_dir).unwrap().crate_dir;
    fs::create_dir_all(crate_dir.join("target")).unwrap();
    fs::write(crate_dir.join("target/cached"), "build output").unwrap();
    let lock_before = fs::read(crate_dir.join("Cargo.lock")).expect("cargo metadata writes the lock file");
    fs::write(crate_dir.join("src/stale.rs"), "// stale").unwrap();
    let patch_before = fs::read(crate_dir.join("src/patch.rs")).unwrap();

    generate_instrument_crate(&golden_synth(), &output_dir).unwrap();

    assert_eq!(fs::read(crate_dir.join("src/patch.rs")).unwrap(), patch_before, "the output is deterministic");
    assert!(!crate_dir.join("src/stale.rs").exists());
    assert_eq!(fs::read_to_string(crate_dir.join("target/cached")).unwrap(), "build output");
    assert_eq!(fs::read(crate_dir.join("Cargo.lock")).unwrap(), lock_before);
  }

  #[test]
  fn a_failed_build_leaves_no_patch_rs_of_an_earlier_build() {
    let output_dir = output_dir("failed-rebuild");
    let crate_dir = generate_instrument_crate(&golden_synth(), &output_dir).unwrap().crate_dir;
    let broken = golden_synth_with_patch("failed-rebuild", |patch| patch.replace("kahuna-std/sine", "kahuna-std/does-not-exist"));

    let error = generate_instrument_crate(&broken, &output_dir).unwrap_err();

    assert!(format!("{error:#}").contains("kahuna-std/does-not-exist"));
    assert!(!crate_dir.join("src/patch.rs").exists());
    assert!(!crate_dir.join("src/main.rs").exists());
  }

  #[test]
  fn an_unparsable_patch_leaves_an_earlier_build_untouched() {
    let output_dir = output_dir("unparsable-rebuild");
    let crate_dir = generate_instrument_crate(&golden_synth(), &output_dir).unwrap().crate_dir;
    let broken = golden_synth_with_patch("unparsable-rebuild", |_| "not json".to_string());

    assert!(generate_instrument_crate(&broken, &output_dir).is_err());

    assert!(crate_dir.join("src/patch.rs").is_file());
  }

  #[test]
  fn refuses_to_build_into_a_rust_directory_that_was_not_generated() {
    let output_dir = output_dir("foreign");
    fs::create_dir_all(output_dir.join("rust")).unwrap();
    fs::write(output_dir.join("rust/Cargo.toml"), "[package]\nname = \"mine\"\n").unwrap();

    let error = generate_instrument_crate(&golden_synth(), &output_dir).unwrap_err();

    assert!(format!("{error:#}").contains("Refusing to clean"), "{error:#}");
    assert!(output_dir.join("rust/Cargo.toml").is_file());
  }

  #[cfg(unix)]
  mod build_with_cargo {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    fn fake_cargo(name: &str, script: &str) -> PathBuf {
      let path = output_dir(&format!("{name}-cargo")).join("cargo");
      fs::create_dir_all(path.parent().unwrap()).unwrap();
      fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
      fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
      path
    }

    /// Builds "golden-synth" next to the fake cargo and reports it like cargo does.
    const BUILDS_AN_EXECUTABLE: &str = r#"D=$(dirname "$0")
printf 'built' > "$D/golden-synth"
chmod +x "$D/golden-synth"
echo "{\"reason\":\"compiler-artifact\",\"target\":{\"kind\":[\"bin\"],\"name\":\"golden-synth\"},\"executable\":\"$D/golden-synth\"}""#;

    #[test]
    fn copies_the_executable_to_bin_and_reports_both_files() {
      let cargo = fake_cargo("report", BUILDS_AN_EXECUTABLE);
      let output_dir = output_dir("report");

      let report = build_instrument_with_cargo(cargo.as_os_str(), &golden_synth(), &output_dir, &[BuildTarget::Standalone]).unwrap();

      assert_eq!(report.instrument_handle, "golden-synth");
      assert_eq!(report.crate_dir, output_dir.join("rust"));
      let path = output_dir.canonicalize().unwrap().join("bin").join(format!("golden-synth{}", std::env::consts::EXE_SUFFIX));
      assert_eq!(report.artifacts, [Artifact { target: BuildTarget::Standalone, path: path.clone() }]);
      assert_eq!(fs::read_to_string(path).unwrap(), "built");
      assert!(report.crate_dir.join("src/patch.rs").is_file());
    }

    #[test]
    fn a_failed_build_leaves_the_executable_of_the_earlier_build() {
      let output_dir = output_dir("keeps-artifact");
      let working = fake_cargo("keeps-artifact", BUILDS_AN_EXECUTABLE);
      let artifact = build_instrument_with_cargo(working.as_os_str(), &golden_synth(), &output_dir, &[BuildTarget::Standalone]).unwrap().artifacts.remove(0).path;
      let failing = fake_cargo("keeps-artifact-failing", "exit 101");

      assert!(build_instrument_with_cargo(failing.as_os_str(), &golden_synth(), &output_dir, &[BuildTarget::Standalone]).is_err());

      assert_eq!(fs::read_to_string(artifact).unwrap(), "built");
    }

    #[test]
    fn an_instrument_with_the_default_output_dir_gets_a_gitignore_unless_it_has_one() {
      let cargo = fake_cargo("gitignore", BUILDS_AN_EXECUTABLE);
      let without = golden_synth_with_patch("gitignore-without", |patch| patch.to_string());
      let with = golden_synth_with_patch("gitignore-with", |patch| patch.to_string());
      fs::write(with.join(".gitignore"), "target/\n").unwrap();

      build_instrument_with_cargo(cargo.as_os_str(), &without, &without.join(GENERATED_DIR), &[BuildTarget::Standalone]).unwrap();
      build_instrument_with_cargo(cargo.as_os_str(), &with, &with.join(GENERATED_DIR), &[BuildTarget::Standalone]).unwrap();

      assert_eq!(fs::read_to_string(without.join(".gitignore")).unwrap(), ".kahuna/\n");
      assert_eq!(fs::read_to_string(with.join(".gitignore")).unwrap(), "target/\n");
    }

    #[test]
    fn an_instrument_with_another_output_dir_gets_no_gitignore() {
      let cargo = fake_cargo("no-gitignore", BUILDS_AN_EXECUTABLE);
      let instrument = golden_synth_with_patch("no-gitignore", |patch| patch.to_string());

      build_instrument_with_cargo(cargo.as_os_str(), &instrument, &output_dir("no-gitignore-out"), &[BuildTarget::Standalone]).unwrap();

      assert!(!instrument.join(".gitignore").exists());
    }

    #[test]
    fn a_failed_cargo_build_names_the_generated_patch_and_the_patch_it_came_from() {
      let cargo = fake_cargo("failure", "exit 101");
      let output_dir = output_dir("failure");

      let error = build_instrument_with_cargo(cargo.as_os_str(), &golden_synth(), &output_dir, &[BuildTarget::Standalone]).unwrap_err();

      let message = format!("{error:#}");
      assert!(message.contains(&output_dir.join("rust/src/patch.rs").display().to_string()), "{message}");
      assert!(message.contains(&golden_synth().join("patch.json").display().to_string()), "{message}");
      assert!(message.contains("101"), "{message}");
    }

    #[test]
    fn a_patch_that_does_not_compile_never_starts_cargo() {
      let marker = output_dir("never-started-marker");
      let cargo = fake_cargo("never-started", &format!("touch '{}'", marker.display()));
      let broken = golden_synth_with_patch("never-started", |patch| patch.replace("kahuna-std/sine", "kahuna-std/does-not-exist"));

      assert!(build_instrument_with_cargo(cargo.as_os_str(), &broken, &output_dir("never-started"), &[BuildTarget::Standalone]).is_err());

      assert!(!marker.exists(), "cargo must not run for a patch that does not compile");
    }
  }

  /// Slow: compiles the generated crate and the toolchain's dependencies (cpal, midir) and, on
  /// Linux, needs the ALSA headers (`libasound2-dev`). Run with `cargo test -- --ignored`.
  #[test]
  #[ignore = "runs cargo build --release on the generated crate"]
  fn building_the_golden_instrument_produces_an_executable() {
    let report = build_instrument(&golden_synth(), &output_dir("real-build"), &[BuildTarget::Standalone]).unwrap();

    let artifact = &report.artifacts[0].path;
    assert!(artifact.is_file(), "{}", artifact.display());
    assert!(artifact.ends_with(format!("bin/golden-synth{}", std::env::consts::EXE_SUFFIX)));
  }

  /// Slow: like `building_the_golden_instrument_produces_an_executable`.
  #[test]
  #[ignore = "runs cargo build --release on the generated crates"]
  fn building_the_golden_instrument_produces_all_targets() {
    let targets = [BuildTarget::Standalone, BuildTarget::Clap, BuildTarget::Vst3];

    let report = build_instrument(&golden_synth(), &output_dir("all-targets"), &targets).unwrap();

    assert_eq!(report.artifacts.len(), 3);
    for artifact in &report.artifacts {
      assert!(artifact.path.exists(), "{}", artifact.path.display());
    }
  }

  /// Slow: needs the toolchain's dependencies (cpal, midir) and, on Linux, the ALSA headers
  /// (`libasound2-dev`). Run with `cargo test -- --ignored`.
  #[test]
  #[ignore = "runs cargo check on the generated crate"]
  fn the_generated_crate_of_the_golden_instrument_passes_cargo_check() {
    let generated = generate_instrument_crate(&golden_synth(), &output_dir("cargo-check")).unwrap();
    let manifest = generated.crate_dir.join("Cargo.toml");
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());

    let check = std::process::Command::new(&cargo)
      .args(["check", "--all-targets", "--manifest-path"])
      .arg(&manifest)
      .output()
      .unwrap();
    assert!(
      check.status.success(),
      "cargo check failed for {}:\n{}",
      manifest.display(),
      String::from_utf8_lossy(&check.stderr)
    );

    // units in kahuna-std implement the traits of kahuna-core: there must be exactly one copy of it
    let metadata = std::process::Command::new(&cargo)
      .args(["metadata", "--format-version", "1", "--manifest-path"])
      .arg(&manifest)
      .output()
      .unwrap();
    let metadata: serde_json::Value = serde_json::from_slice(&metadata.stdout).unwrap();
    let copies = metadata["packages"].as_array().unwrap().iter().filter(|package| package["name"] == "kahuna-core").count();
    assert_eq!(copies, 1, "kahuna-core must resolve to one path");
  }

  #[test]
  fn the_catalog_a_live_host_reads_is_the_catalog_of_the_compiler() {
    let resolved = resolve_libraries(&InstrumentMetadata::from_dir(&golden_synth()).unwrap(), &output_dir("catalog")).unwrap();
    let written = serde_json::to_value(&resolved.catalog).unwrap();

    let read: StaticCatalog = serde_json::from_str(&written.to_string()).unwrap();

    assert_eq!(serde_json::to_value(&read).unwrap(), written);
    assert_eq!(read.units().len(), resolved.catalog.units().len());
  }

  /// Slow: like `building_the_golden_instrument_produces_an_executable`.
  #[test]
  #[ignore = "runs cargo build --release on the generated live host"]
  fn building_the_live_host_needs_no_readable_patch() {
    let instrument_dir = golden_synth_with_patch("live-host", |_| "not json".to_string());

    let host = build_live_host(&instrument_dir, &output_dir("live-host-build")).unwrap();

    assert!(host.executable.is_file(), "{}", host.executable.display());
  }

  #[test]
  fn reports_a_missing_patch_file() {
    let instrument_dir = output_dir("no-patch-instrument");
    fs::create_dir_all(&instrument_dir).unwrap();
    fs::copy(golden_synth().join(INSTRUMENT_FILE), instrument_dir.join(INSTRUMENT_FILE)).unwrap();

    let error = generate_instrument_patch(&instrument_dir, &output_dir("no-patch")).unwrap_err();

    assert!(format!("{error:#}").contains("patch.json"), "{error:#}");
  }
}
