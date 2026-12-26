//! `kahuna-compiler analyze`, run as the Studio runs it.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use serde_json::{json, Value};

#[test]
fn a_valid_patch_gives_an_empty_list() {
  let patch = fs::read_to_string(golden_synth().join("patch.json")).unwrap();

  assert_eq!(diagnostics_of(&instrument("valid", "0.1"), &patch), json!([]));
}

#[test]
fn prints_the_errors_of_the_patch_from_stdin_with_their_place() {
  let patch = r#"{ "nodes": [ { "id": "sine_0", "kind": "module", "unit": "kahuna-std/sine" } ] }"#;

  let diagnostics = diagnostics_of(&instrument("errors", "0.1"), patch);

  assert_eq!(diagnostics.as_array().unwrap().len(), 1, "{diagnostics}");
  assert_eq!(diagnostics[0]["severity"], "error");
  assert_eq!(diagnostics[0]["code"], "missing_connection");
  assert_eq!(diagnostics[0]["node"], "sine_0");
  assert_eq!(diagnostics[0]["port"], "frequency");
  assert!(diagnostics[0]["message"].as_str().unwrap().contains("sine_0.frequency"));
}

#[test]
fn with_ranges_it_prints_the_diagnostics_and_the_values_of_the_ports() {
  let patch = fs::read_to_string(golden_synth().join("patch.json")).unwrap();
  let mut compiler = Command::new(env!("CARGO_BIN_EXE_kahuna-compiler"));

  let output = run(compiler.args(["analyze", "--ranges"]), &instrument("ranges", "0.1"), &patch);

  assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
  let report: Value = serde_json::from_slice(&output.stdout).expect("stdout is JSON");
  assert_eq!(report["diagnostics"], json!([]));
  assert_eq!(report["ranges"]["outputs"]["sine_0.out"], json!([-1.0, 1.0]));
}

#[test]
fn a_patch_that_cannot_be_read_is_a_result_too() {
  let diagnostics = diagnostics_of(&instrument("unreadable", "0.1"), "not json");

  assert_eq!(diagnostics[0]["code"], "invalid_json");
}

#[test]
fn neither_reads_patch_json_nor_writes_into_the_instrument_directory() {
  let dir = instrument("untouched", "0.1");
  fs::write(dir.join("patch.json"), "not json").unwrap();

  assert_eq!(diagnostics_of(&dir, r#"{ "nodes": [] }"#), json!([]));

  let mut files = fs::read_dir(&dir).unwrap().map(|entry| entry.unwrap().file_name()).collect::<Vec<_>>();
  files.sort();
  assert_eq!(files, ["instrument.toml", "patch.json"]);
}

/// Elsewhere than on Unix, `TMPDIR` does not move the temporary directory.
#[cfg(unix)]
#[test]
fn leaves_nothing_in_the_temporary_directory() {
  let temporary = instrument("temporary", "0.1").join("tmp");
  fs::create_dir_all(&temporary).unwrap();

  let output = run(Command::new(env!("CARGO_BIN_EXE_kahuna-compiler")).arg("analyze").env("TMPDIR", &temporary), &instrument("leftovers", "0.1"), r#"{ "nodes": [] }"#);

  assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
  assert_eq!(fs::read_dir(&temporary).unwrap().count(), 0);
}

#[test]
fn fails_when_the_instrument_is_for_another_toolchain() {
  let output = run_analyze(&instrument("other-toolchain", "9.0"), r#"{ "nodes": [] }"#);

  assert!(!output.status.success());
  assert!(output.stdout.is_empty());
  assert!(String::from_utf8_lossy(&output.stderr).contains("9.0"));
}

fn diagnostics_of(instrument_dir: &Path, patch: &str) -> Value {
  let output = run_analyze(instrument_dir, patch);
  assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
  serde_json::from_slice(&output.stdout).expect("stdout is JSON")
}

fn run_analyze(instrument_dir: &Path, patch: &str) -> Output {
  run(Command::new(env!("CARGO_BIN_EXE_kahuna-compiler")).arg("analyze"), instrument_dir, patch)
}

fn run(compiler: &mut Command, instrument_dir: &Path, patch: &str) -> Output {
  let mut child = compiler
    .arg(instrument_dir)
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .spawn()
    .unwrap();
  // a compiler that fails early may not read the patch
  let _ = child.stdin.take().unwrap().write_all(patch.as_bytes());
  child.wait_with_output().unwrap()
}

fn golden_synth() -> PathBuf {
  Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/instruments/golden-synth")
}

/// A directory with nothing but an `instrument.toml`.
fn instrument(name: &str, toolchain: &str) -> PathBuf {
  let dir = std::env::temp_dir().join(format!("kahuna-analyze-test-{name}-{}", std::process::id()));
  let _ = fs::remove_dir_all(&dir);
  fs::create_dir_all(&dir).unwrap();
  let metadata = format!(
    "name = \"Analyze\"\nhandle = \"analyze\"\ncreator = \"kahuna-studio\"\nversion = \"0.1.0\"\nkahuna = \"{toolchain}\"\n"
  );
  fs::write(dir.join("instrument.toml"), metadata).unwrap();
  dir
}
