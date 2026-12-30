//! `schemas/patch.schema.json` describes the structure of `patch.json`. It is generated from the types
//! of the compiler; this test fails when the file is out of date (`UPDATE_SCHEMA=1 cargo test` rewrites it)
//! and checks that the patches of the repository fit the schema and invalid ones do not.

use jsonschema::Validator;
use kahuna_compiler::api::patch_schema;
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};

const SCHEMA_FILE: &str = "../schemas/patch.schema.json";

#[test]
fn the_schema_file_is_the_schema_of_the_types() {
    let generated = format!("{}\n", serde_json::to_string_pretty(&patch_schema()).unwrap());
    let path = repository_path(SCHEMA_FILE);

    if std::env::var("UPDATE_SCHEMA").is_ok() {
        fs::write(&path, &generated).unwrap();
    }

    let on_disk = fs::read_to_string(&path).unwrap_or_default().replace("\r\n", "\n");
    assert_eq!(on_disk, generated, "schemas/patch.schema.json is out of date: run `UPDATE_SCHEMA=1 cargo test -p kahuna-compiler --test patch_schema`");
}

#[test]
fn the_patches_of_the_repository_fit_the_schema() {
    let validator = validator();
    let patches = patch_files();
    assert!(patches.len() >= 4, "found only {patches:?}");

    for path in patches {
        let patch: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        let errors: Vec<String> = validator.iter_errors(&patch).map(|error| error.to_string()).collect();
        assert!(errors.is_empty(), "{}: {errors:?}", path.display());
    }
}

#[test]
fn a_patch_may_name_its_schema_and_carry_fields_the_compiler_ignores() {
    let patch = json!({ "$schema": "../../schemas/patch.schema.json", "nodes": [], "positions": { "a": [0, 0] } });

    assert!(validator().is_valid(&patch));
}

#[test]
fn invalid_patches_do_not_fit_the_schema() {
    let node = |extra: Value| {
        let mut node = json!({ "id": "a_0", "kind": "module", "unit": "kahuna-std/sine" });
        node.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        node
    };
    let region = |lanes: Value, nodes: Value| json!({ "id": "poly_0", "kind": "region", "region": "kahuna-std/poly", "lanes": lanes, "nodes": nodes });
    let edge = |from: &str, to: &str| json!({ "from": from, "to": to });

    let parameter = |extra: Value| {
        let mut parameter = json!({ "id": "release", "name": "Release", "port": "adsr_0.release" });
        parameter.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        parameter
    };

    let invalid = [
        ("no nodes", json!({ "edges": [] })),
        ("a node without id", json!({ "nodes": [{ "kind": "module", "unit": "kahuna-std/sine" }] })),
        ("an unknown interface", json!({ "nodes": [{ "id": "cv_in_0", "kind": "interface", "interface": "cv_in" }] })),
        ("an unknown merge mode", json!({ "nodes": [{ "id": "m_0", "kind": "merge", "mode": "max" }] })),
        ("an unknown kind of node", json!({ "nodes": [node(json!({ "kind": "reverb" }))] })),
        ("a module without unit", json!({ "nodes": [{ "id": "a_0", "kind": "module" }] })),
        ("a merge without mode", json!({ "nodes": [{ "id": "m_0", "kind": "merge" }] })),
        ("a region without lanes", json!({ "nodes": [{ "id": "poly_0", "kind": "region", "region": "kahuna-std/poly", "nodes": [] }] })),
        ("a region with zero lanes", json!({ "nodes": [region(json!(0), json!([]))] })),
        ("a region with a fractional number of lanes", json!({ "nodes": [region(json!(2.5), json!([]))] })),
        ("an invalid node inside of a region", json!({ "nodes": [region(json!(2), json!([{ "kind": "module", "unit": "kahuna-std/sine" }]))] })),
        ("an edge without target", json!({ "nodes": [], "edges": [{ "from": "a_0.out" }] })),
        ("a port reference without a dot", json!({ "nodes": [], "edges": [edge("a_0", "b_0.in")] })),
        ("a port reference with a space", json!({ "nodes": [], "edges": [edge("a 0.out", "b_0.in")] })),
        ("a port reference with an index that is not a number", json!({ "nodes": [], "edges": [edge("a_0.out", "b_0.in[x]")] })),
        ("an offset that is a string", json!({ "nodes": [], "edges": [{ "from": "a_0.out", "to": "b_0.in", "low": "half" }] })),
        ("a default for something that is not a port", json!({ "nodes": [], "defaults": { "adsr_0": 1.0 } })),
        ("a default of a port with an index", json!({ "nodes": [], "defaults": { "mult_0.in[0]": 1.0 } })),
        ("a default that is a string", json!({ "nodes": [], "defaults": { "adsr_0.release": "long" } })),
        ("a parameter without id", json!({ "nodes": [], "parameters": [{ "name": "Release", "port": "adsr_0.release" }] })),
        ("a parameter id with a space", json!({ "nodes": [], "parameters": [parameter(json!({ "id": "amp release" }))] })),
        ("a parameter without a name", json!({ "nodes": [], "parameters": [parameter(json!({ "name": "" }))] })),
        ("a parameter for something that is not a port", json!({ "nodes": [], "parameters": [parameter(json!({ "port": "adsr_0" }))] })),
        ("a parameter range with one end", json!({ "nodes": [], "parameters": [parameter(json!({ "range": [0] }))] })),
        ("a parameter skew of zero", json!({ "nodes": [], "parameters": [parameter(json!({ "skew": 0 }))] })),
    ];

    let validator = validator();
    for (name, patch) in invalid {
        assert!(!validator.is_valid(&patch), "the schema accepts {name}: {patch}");
    }
}

#[test]
fn the_schema_lists_the_interfaces_and_merge_modes() {
    let schema = patch_schema();

    assert_eq!(schema["$defs"]["InterfaceKind"]["enum"], json!(["midi_in", "midi_out", "audio_in", "audio_out"]));
    assert_eq!(schema["$defs"]["MergeMode"]["enum"], json!(["average", "sum"]));
}

fn validator() -> Validator {
    jsonschema::validator_for(&patch_schema()).expect("the schema is valid")
}

fn patch_files() -> Vec<PathBuf> {
    let instruments = [repository_path("../examples"), repository_path("tests/fixtures/instruments")];
    instruments
        .iter()
        .flat_map(|directory| fs::read_dir(directory).into_iter().flatten().flatten())
        .map(|entry| entry.path().join("patch.json"))
        .filter(|path| path.is_file())
        .collect()
}

fn repository_path(relative: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(relative)
}
