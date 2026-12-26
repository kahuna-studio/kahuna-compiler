//! `kahuna-compiler catalog`, run as the Studio runs it.

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};

use serde_json::{json, Value};

#[test]
fn prints_units_with_ports_defaults_ranges_and_options() {
  let catalog = catalog_of(&instrument("units", "0.1"));

  let adsr = unit(&catalog, "kahuna-std/adsr");
  assert_eq!(adsr["kind"], "module");
  assert_eq!(adsr["short_name"], "adsr");
  assert_eq!(
    port(adsr, "inputs", "attack"),
    &json!({ "name": "attack", "kind": "parameter", "value_type": "f32", "arity": "optional", "default": 0.01, "range": [0.0, null] })
  );
  assert_eq!(port(adsr, "outputs", "envelope"), &json!({ "name": "envelope", "kind": "signal", "value_type": "f32", "range": [0.0, 1.0] }));

  let sine = unit(&catalog, "kahuna-std/sine");
  assert_eq!(port(sine, "inputs", "frequency")["range"], json!([0.0, 20000.0]));
  assert_eq!(port(sine, "outputs", "out")["range"], json!([-1.0, 1.0]));

  let multiply = unit(&catalog, "kahuna-std/multiply");
  assert_eq!(multiply["kind"], "operator");
  assert_eq!(multiply["inputs"][0]["arity"], "variadic");
  assert_eq!(multiply["inputs"][0]["min_connections"], 2);

  let offset = port(unit(&catalog, "kahuna-std/scale-offset"), "inputs", "offset");
  assert_eq!(offset["range"], json!([-1.0, 1.0]));

  let color = port(unit(&catalog, "kahuna-std/noise"), "inputs", "color");
  assert_eq!(color["options"], json!(["White", "Pink", "Brown"]));

  assert_eq!(unit(&catalog, "kahuna-std/poly")["kind"], "region");
  assert_eq!(unit(&catalog, "kahuna-std/to-freq")["kind"], "converter");
}

#[test]
fn prints_every_interface_and_merge_mode_of_the_patch_schema() {
  let catalog = catalog_of(&instrument("interfaces", "0.1"));

  let schema = kahuna_compiler::api::patch_schema().to_string();
  let interfaces = catalog["interfaces"].as_array().unwrap();
  assert_eq!(interfaces.len(), 4);
  for interface in interfaces {
    assert!(schema.contains(interface["interface"].as_str().unwrap()), "{interface}");
  }
  let audio_out = interfaces.iter().find(|interface| interface["interface"] == "audio_out").unwrap();
  assert_eq!(audio_out["inputs"].as_array().unwrap().len(), 2);
  assert_eq!(audio_out["inputs"][0]["range"], json!([-1.0, 1.0]));
  assert_eq!(catalog["merge"]["modes"], json!(["average", "sum"]));
  assert_eq!(catalog["merge"]["inputs"], json!([{ "name": "in", "arity": "required" }]));
}

#[test]
fn lists_units_patches_cannot_use_with_the_reason() {
  let catalog = catalog_of(&instrument("unsupported", "0.1"));

  let unsupported = catalog["unsupported_units"].as_array().unwrap();
  let select = unsupported.iter().find(|entry| entry["unit"] == "kahuna-std/select").expect("select");
  assert!(!select["reason"].as_str().unwrap().is_empty());
}

#[test]
fn needs_no_patch_and_keeps_stdout_to_the_json() {
  let dir = instrument("no-patch", "0.1");

  catalog_of(&dir);

  assert!(!dir.join("patch.json").exists());
  assert_eq!(fs::read_to_string(dir.join(".gitignore")).unwrap(), ".kahuna/\n");
}

#[test]
fn rejects_an_instrument_for_another_toolchain() {
  let output = run_catalog(&instrument("other-toolchain", "9.0"));

  assert!(!output.status.success());
  assert!(output.stdout.is_empty());
  assert!(String::from_utf8_lossy(&output.stderr).contains("9.0"));
}

fn catalog_of(instrument_dir: &PathBuf) -> Value {
  let output = run_catalog(instrument_dir);
  assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
  serde_json::from_slice(&output.stdout).expect("stdout is JSON")
}

fn run_catalog(instrument_dir: &PathBuf) -> Output {
  Command::new(env!("CARGO_BIN_EXE_kahuna-compiler"))
    .arg("catalog")
    .arg(instrument_dir)
    .output()
    .unwrap()
}

/// A directory with nothing but an `instrument.toml`.
fn instrument(name: &str, toolchain: &str) -> PathBuf {
  let dir = std::env::temp_dir().join(format!("kahuna-catalog-{name}-{}", std::process::id()));
  let _ = fs::remove_dir_all(&dir);
  fs::create_dir_all(&dir).unwrap();
  let metadata = format!(
    "name = \"Catalog\"\nhandle = \"catalog\"\ncreator = \"kahuna-studio\"\nversion = \"0.1.0\"\nkahuna = \"{toolchain}\"\n"
  );
  fs::write(dir.join("instrument.toml"), metadata).unwrap();
  dir
}

fn unit<'a>(catalog: &'a Value, unit: &str) -> &'a Value {
  catalog["units"].as_array().unwrap().iter().find(|entry| entry["unit"] == unit).unwrap_or_else(|| panic!("{unit} is missing"))
}

fn port<'a>(unit: &'a Value, direction: &str, name: &str) -> &'a Value {
  unit[direction].as_array().unwrap().iter().find(|port| port["name"] == name).unwrap_or_else(|| panic!("{name} is missing"))
}
