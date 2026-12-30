//! Builds the generated crates with cargo and finds what it produced.
//!
//! Cargo runs with `--message-format=json-render-diagnostics`: compiler errors and warnings are
//! rendered by cargo itself and stream to this process's stderr while the build runs, and what
//! arrives on stdout is one JSON message per line, among them the `compiler-artifact` messages that
//! name the files cargo has built. Executable and plugin library are taken from those, so they are found wherever
//! cargo puts it (a `CARGO_TARGET_DIR` or `build.target-dir` setting included).

use std::ffi::{OsStr, OsString};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use eyre::{ensure, eyre, Result, WrapErr};

/// The cargo that started this process (`cargo run` sets `CARGO`), otherwise the one on the `PATH`.
pub fn cargo_program() -> OsString {
  std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into())
}

/// What a build is to produce.
#[derive(Debug, Clone, Copy)]
pub struct Build<'a> {
  /// The directory of the crate cargo is started on.
  pub crate_dir: &'a Path,
  /// Build every crate of its workspace, not only this one.
  pub whole_workspace: bool,
  /// The package whose executable is wanted.
  pub executable: Option<&'a str>,
  /// The package whose dynamic library is wanted.
  pub library: Option<&'a str>,
}

/// The files of a build, those that were asked for in [`Build`].
#[derive(Debug, Default, PartialEq)]
pub struct Products {
  pub executable: Option<PathBuf>,
  pub library: Option<PathBuf>,
}

/// Runs `cargo build --release` for the crate in `crate_dir` and returns the path of the executable
/// that is named like the package.
pub fn build_release(cargo: &OsStr, crate_dir: &Path, package_name: &str) -> Result<PathBuf> {
  let build = Build { crate_dir, whole_workspace: false, executable: Some(package_name), library: None };
  build_products(cargo, build)?.executable.ok_or_else(|| missing("executable", package_name))
}

/// Runs `cargo build --release` and returns the files that `build` asks for, all of which exist when it
/// succeeds. Progress and compiler messages go to stderr as they happen.
pub fn build_products(cargo: &OsStr, build: Build) -> Result<Products> {
  let mut cargo_process = Command::new(cargo)
    .args(["build", "--release", "--message-format=json-render-diagnostics", "--manifest-path"])
    .arg(build.crate_dir.join("Cargo.toml"))
    .args(build.whole_workspace.then_some("--workspace"))
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::inherit())
    .spawn()
    .wrap_err_with(|| format!("Cannot run {cargo:?}; is cargo installed and on the PATH?"))?;

  let stdout = cargo_process.stdout.take().expect("stdout is piped");
  let mut products = Products::default();
  for line in BufReader::new(stdout).lines() {
    let line = line.wrap_err("Cannot read the output of cargo")?;
    if let Some(path) = build.executable.and_then(|package| executable_of_message(&line, package)) {
      products.executable = Some(path);
    }
    if let Some(path) = build.library.and_then(|package| library_of_message(&line, package)) {
      products.library = Some(path);
    }
  }

  let status = cargo_process.wait().wrap_err("Cannot wait for cargo")?;
  ensure!(status.success(), "cargo build failed: {status}");
  if let Some(package) = build.executable {
    ensure!(products.executable.is_some(), missing("executable", package));
  }
  if let Some(package) = build.library {
    ensure!(products.library.is_some(), missing("library", package));
  }
  Ok(products)
}

fn missing(what: &str, package_name: &str) -> eyre::Report {
  eyre!("cargo build succeeded but reported no {what} named '{package_name}'")
}

/// The executable of a `compiler-artifact` message for the binary target `package_name`.
/// Every other line, JSON or not, is none of our business.
fn executable_of_message(line: &str, package_name: &str) -> Option<PathBuf> {
  let message = artifact_of_kind(line, "bin")?;
  if message["target"]["name"] != package_name {
    return None;
  }
  message["executable"].as_str().map(PathBuf::from)
}

/// The dynamic library of a `compiler-artifact` message for the `cdylib` of `package_name`. Next to it,
/// cargo lists files like import libraries and debug symbols.
fn library_of_message(line: &str, package_name: &str) -> Option<PathBuf> {
  let message = artifact_of_kind(line, "cdylib")?;
  // Whether cargo writes the name of a library target with dashes or underscores depends on its version.
  if message["target"]["name"].as_str()?.replace('-', "_") != package_name.replace('-', "_") {
    return None;
  }
  message["filenames"]
    .as_array()?
    .iter()
    .filter_map(|filename| filename.as_str())
    .find(|filename| filename.ends_with(std::env::consts::DLL_SUFFIX))
    .map(PathBuf::from)
}

fn artifact_of_kind(line: &str, kind: &str) -> Option<serde_json::Value> {
  let message: serde_json::Value = serde_json::from_str(line).ok()?;
  let is_wanted = message["reason"] == "compiler-artifact"
    && message["target"]["kind"].as_array()?.iter().any(|candidate| candidate == kind);
  is_wanted.then_some(message)
}

#[cfg(test)]
mod tests {
  use super::*;

  const BIN_ARTIFACT: &str = r#"{"reason":"compiler-artifact","package_id":"my-synth 0.1.0 (path+file:///x)","target":{"kind":["bin"],"crate_types":["bin"],"name":"my-synth"},"executable":"/x/target/release/my-synth","fresh":false}"#;

  fn artifact(kind: &str, name: &str, executable: &str) -> String {
    format!(r#"{{"reason":"compiler-artifact","target":{{"kind":["{kind}"],"name":"{name}"}},"executable":{executable}}}"#)
  }

  #[test]
  fn takes_the_executable_of_the_binary_artifact() {
    assert_eq!(executable_of_message(BIN_ARTIFACT, "my-synth"), Some(PathBuf::from("/x/target/release/my-synth")));
  }

  #[test]
  fn ignores_the_library_artifact_of_the_same_package() {
    let library = artifact("lib", "my-synth", "null");

    assert_eq!(executable_of_message(&library, "my-synth"), None);
  }

  #[test]
  fn ignores_binaries_of_other_packages() {
    let other = artifact("bin", "other", r#""/x/other""#);

    assert_eq!(executable_of_message(&other, "my-synth"), None);
  }

  #[test]
  fn takes_the_dynamic_library_of_the_cdylib_artifact() {
    let library = format!("/x/my_synth_plugin{}", std::env::consts::DLL_SUFFIX);
    let message = format!(
      r#"{{"reason":"compiler-artifact","target":{{"kind":["cdylib"],"name":"my_synth_plugin"}},"filenames":["/x/my_synth_plugin.pdb","{library}"]}}"#
    );

    assert_eq!(library_of_message(&message, "my-synth-plugin"), Some(PathBuf::from(library)));
    assert_eq!(library_of_message(&message, "other-plugin"), None);
    assert_eq!(library_of_message(BIN_ARTIFACT, "my-synth"), None);
  }

  #[test]
  fn ignores_other_messages_and_lines_that_are_not_json() {
    for line in [r#"{"reason":"build-finished","success":true}"#, r#"{"reason":"build-script-executed"}"#, "Compiling", ""] {
      assert_eq!(executable_of_message(line, "my-synth"), None, "{line}");
    }
  }

  #[cfg(unix)]
  mod with_a_fake_cargo {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    fn fake_cargo(name: &str, script: &str) -> PathBuf {
      let dir = std::env::temp_dir().join(format!("kahuna-cargo-runner-{name}-{}", std::process::id()));
      let _ = fs::remove_dir_all(&dir);
      fs::create_dir_all(&dir).unwrap();
      let path = dir.join("cargo");
      fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
      fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
      path
    }

    #[test]
    fn returns_the_executable_cargo_reports() {
      let cargo = fake_cargo("ok", &format!("echo '{BIN_ARTIFACT}'"));

      let executable = build_release(cargo.as_os_str(), Path::new("/crate"), "my-synth").unwrap();

      assert_eq!(executable, Path::new("/x/target/release/my-synth"));
    }

    #[test]
    fn builds_in_release_mode_with_the_manifest_of_the_crate() {
      let arguments_file = std::env::temp_dir().join(format!("kahuna-cargo-arguments-{}", std::process::id()));
      let cargo = fake_cargo("arguments", &format!("echo \"$@\" > '{}'\necho '{BIN_ARTIFACT}'", arguments_file.display()));

      build_release(cargo.as_os_str(), Path::new("/crate"), "my-synth").unwrap();

      let arguments = fs::read_to_string(&arguments_file).unwrap();
      assert_eq!(
        arguments.trim(),
        "build --release --message-format=json-render-diagnostics --manifest-path /crate/Cargo.toml"
      );
    }

    #[test]
    fn reports_a_failed_build_with_cargos_exit_status() {
      let cargo = fake_cargo("failing", "echo 'error[E0425]: cannot find value' >&2\nexit 101");

      let error = build_release(cargo.as_os_str(), Path::new("/crate"), "my-synth").unwrap_err();

      assert!(format!("{error}").contains("cargo build failed") && format!("{error}").contains("101"), "{error}");
    }

    #[test]
    fn reports_a_build_that_produced_no_executable() {
      let cargo = fake_cargo("no-artifact", "echo '{\"reason\":\"build-finished\",\"success\":true}'");

      let error = build_release(cargo.as_os_str(), Path::new("/crate"), "my-synth").unwrap_err();

      assert!(format!("{error}").contains("no executable named 'my-synth'"), "{error}");
    }

    #[test]
    fn reports_a_cargo_that_cannot_be_run() {
      let error = build_release(OsStr::new("/nonexistent/cargo"), Path::new("/crate"), "my-synth").unwrap_err();

      assert!(format!("{error:#}").contains("Cannot run"), "{error:#}");
    }
  }
}
