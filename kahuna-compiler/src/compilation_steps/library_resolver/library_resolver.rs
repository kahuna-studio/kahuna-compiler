//! Finds the unit libraries an instrument uses and builds a unit catalog from their manifests.
//!
//! The compiler writes the generated `{instrument}` crate's Cargo.toml with every library as a
//! dependency, then asks `cargo metadata` where Cargo put each of them. Nothing is compiled.
//!
//! For now the only source of units is `kahuna-std`, which every instrument gets without listing it.
//! `[libraries]` in instrument.toml is rejected until other libraries are supported.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use eyre::{bail, ensure, eyre, Result, WrapErr};
use serde_json::Value as Json;

use kahuna_unit_syntax::{is_valid_unit_id, port_value_alias};

use crate::compilation_steps::crate_writer::crate_writer::{
  crate_dir, path_specification, toolchain_crate_dir, write_probe_crate, CargoDependency,
};
use kahuna_patch::instrument::InstrumentMetadata;
use crate::compilation_steps::library_manifest_generator::library_manifest::{
  LibraryManifest, PortDirection, PortEntry, StreamType, UnitEntry, UnitKind, FORMAT_VERSION, LIBRARY_MANIFEST_FILE,
};
use kahuna_patch::catalog::{
  Arity, CallStyle, Constant, PortSpec, StaticCatalog, UnitSpec, ValueKind, ValueRange, ValueType,
};

/// The standard library: a sibling of this crate in the toolchain repository, and a dependency of
/// every generated crate. It is both the crate name and what patches write before the slash.
const STD_LIBRARY: &str = "kahuna-std";

/// A unit library as the generated crate depends on it.
#[derive(Debug, Clone, PartialEq)]
struct LibraryDependency {
  /// The dependency key in the generated Cargo.toml, and what patches write before the slash.
  key: String,
  /// The Cargo dependency specification, with absolute paths.
  specification: toml::Value,
}

impl LibraryDependency {
  fn cargo_dependency(&self) -> CargoDependency {
    CargoDependency { key: self.key.clone(), specification: self.specification.clone() }
  }
}

/// Where `cargo metadata` found a library.
struct LocatedLibrary {
  /// The name generated code uses for the library, e.g. `kahuna_std`.
  extern_name: String,
  directory: PathBuf,
}

#[derive(Debug)]
pub struct ResolvedLibraries {
  /// Every usable unit, keyed `{library}/{unit id}`, e.g. `kahuna-std/adsr`.
  pub catalog: StaticCatalog,
  /// Units left out of the catalog because patches can't use them yet, with the reason.
  pub unsupported_units: Vec<String>,
  /// The libraries as dependencies of the generated crate.
  pub dependencies: Vec<CargoDependency>,
  /// What the manifests declare about ports for editors; patch analysis does not need it.
  pub port_hints: HashMap<PortKey, PortHint>,
  /// The variants of the libraries' enums, for editors.
  pub enum_options: HashMap<EnumKey, Vec<String>>,
}

/// A unit as patches refer to it, and the direction and name of one of its ports.
pub type PortKey = (String, PortDirection, String);

/// A library, and the name of one of its enums as ports write it as their value type.
pub type EnumKey = (String, String);

/// What an editor shows for a port.
#[derive(Debug, Clone, PartialEq)]
pub struct PortHint {
  /// Inputs only: what the port has while it is unconnected and the patch gives it no value.
  pub default: Option<Json>,
}

/// Writes the `Cargo.toml` of the generated project in `output_dir`, locates every library, and reads their manifests.
pub fn resolve_libraries(metadata: &InstrumentMetadata, output_dir: &Path) -> Result<ResolvedLibraries> {
  let dependencies = library_dependencies(metadata)?;

  let crate_dir = crate_dir(output_dir);
  let cargo_dependencies = dependencies.iter().map(LibraryDependency::cargo_dependency).collect::<Vec<_>>();
  write_probe_crate(&crate_dir, metadata, &cargo_dependencies)?;
  let located = locate_dependencies(&crate_dir, &dependencies)?;

  let manifests = dependencies
    .iter()
    .zip(&located)
    .map(|(dependency, located)| {
      let manifest = read_library_manifest(&located.directory)?;
      validate_unit_ids(&dependency.key, &manifest)?;
      Ok(manifest)
    })
    .collect::<Result<Vec<_>>>()?;
  let short_names = short_names(&dependencies, &manifests);

  let mut entries = Vec::new();
  let mut unsupported_units = Vec::new();
  for ((dependency, located), manifest) in dependencies.iter().zip(&located).zip(&manifests) {
    for unit in &manifest.units {
      let reference = format!("{}/{}", dependency.key, unit.id);
      // One unusable unit must not make the rest of its library unusable.
      match unit_spec(unit, &located.extern_name, &short_names[&reference]) {
        Ok(spec) => entries.push((reference, spec)),
        Err(reason) => unsupported_units.push(format!("{reference}: {reason}")),
      }
    }
  }

  let port_hints = port_hints(&dependencies, &manifests);
  let enum_options = enum_options(&dependencies, &manifests);

  Ok(ResolvedLibraries {
    port_hints,
    enum_options,
    catalog: StaticCatalog::new(entries),
    unsupported_units,
    dependencies: cargo_dependencies,
  })
}

fn port_hints(dependencies: &[LibraryDependency], manifests: &[LibraryManifest]) -> HashMap<PortKey, PortHint> {
  dependencies
    .iter()
    .zip(manifests)
    .flat_map(|(dependency, manifest)| manifest.units.iter().map(move |unit| (format!("{}/{}", dependency.key, unit.id), unit)))
    .flat_map(|(reference, unit)| {
      unit.ports.iter().map(move |port| {
        let hint = PortHint { default: port.default.clone() };
        ((reference.clone(), port.direction, port.name.clone()), hint)
      })
    })
    .collect()
}

fn enum_options(dependencies: &[LibraryDependency], manifests: &[LibraryManifest]) -> HashMap<EnumKey, Vec<String>> {
  dependencies
    .iter()
    .zip(manifests)
    .flat_map(|(dependency, manifest)| {
      manifest.enums.iter().map(move |entry| ((dependency.key.clone(), entry.name.clone()), entry.variants.clone()))
    })
    .collect()
}

/// The manifest is written by `kahuna-compiler manifest`, but it is a file in a library's repository
/// and can be stale or edited, so what the compiler relies on is checked here: every id is valid,
/// and no id appears twice, since patches refer to units by `{library}/{id}`.
fn validate_unit_ids(library: &str, manifest: &LibraryManifest) -> Result<()> {
  let mut seen = HashSet::new();
  for unit in &manifest.units {
    ensure!(
      is_valid_unit_id(&unit.id),
      "{LIBRARY_MANIFEST_FILE} of '{library}': unit id '{}' does not match [a-z][a-z0-9]*(-[a-z0-9]+)*",
      unit.id
    );
    ensure!(
      seen.insert(unit.id.as_str()),
      "{LIBRARY_MANIFEST_FILE} of '{library}': unit id '{}' appears more than once; every unit needs its own `id`",
      unit.id
    );
  }
  Ok(())
}

/// The short name of every unit, keyed `{library}/{unit id}`. A unit keeps its id, unless another
/// library has a unit with the same id: then both get the library as a prefix, with an underscore.
/// Ids never contain an underscore, so a prefixed name can't equal an id.
///
/// Every unit takes part, usable in patches yet or not, so a unit's name doesn't change when the
/// generator learns to handle it. It does depend on which libraries an instrument uses.
fn short_names(dependencies: &[LibraryDependency], manifests: &[LibraryManifest]) -> HashMap<String, String> {
  let mut libraries_by_id: HashMap<&str, usize> = HashMap::new();
  for manifest in manifests {
    // Ids are unique within a library (validated), so this counts libraries.
    for unit in &manifest.units {
      *libraries_by_id.entry(&unit.id).or_default() += 1;
    }
  }

  dependencies
    .iter()
    .zip(manifests)
    .flat_map(|(dependency, manifest)| {
      let libraries_by_id = &libraries_by_id;
      manifest.units.iter().map(move |unit| {
        let name = if libraries_by_id[unit.id.as_str()] > 1 {
          format!("{}_{}", dependency.key, unit.id)
        } else {
          unit.id.clone()
        };
        (format!("{}/{}", dependency.key, unit.id), name)
      })
    })
    .collect()
}

fn library_dependencies(metadata: &InstrumentMetadata) -> Result<Vec<LibraryDependency>> {
  ensure!(
    metadata.libraries.is_empty(),
    "[libraries] in instrument.toml is not supported yet (found: {}); remove it. \
     Every instrument can use the units of {STD_LIBRARY} as `{STD_LIBRARY}/{{unit id}}`",
    metadata.libraries.keys().cloned().collect::<Vec<_>>().join(", ")
  );

  Ok(vec![path_dependency(STD_LIBRARY, &std_library_dir())?])
}

fn std_library_dir() -> PathBuf {
  toolchain_crate_dir(STD_LIBRARY)
}

fn path_dependency(key: &str, directory: &Path) -> Result<LibraryDependency> {
  Ok(LibraryDependency {
    key: key.to_string(),
    specification: path_specification(directory)?,
  })
}

/// Returns one location per dependency, in the same order.
fn locate_dependencies(crate_dir: &Path, dependencies: &[LibraryDependency]) -> Result<Vec<LocatedLibrary>> {
  let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
  let output = Command::new(cargo)
    .args(["metadata", "--format-version", "1", "--manifest-path"])
    .arg(crate_dir.join("Cargo.toml"))
    .output()
    .wrap_err("Cannot run cargo metadata")?;
  if !output.status.success() {
    bail!("cargo metadata failed:\n{}", String::from_utf8_lossy(&output.stderr).trim());
  }

  let metadata: Json = serde_json::from_slice(&output.stdout).wrap_err("Cannot parse cargo metadata output")?;
  let packages: HashMap<&str, &Json> = metadata["packages"]
    .as_array()
    .into_iter()
    .flatten()
    .filter_map(|package| Some((package["id"].as_str()?, package)))
    .collect();
  let root_id = metadata["resolve"]["root"].as_str().ok_or_else(|| eyre!("cargo metadata reports no root package"))?;
  let root_node = metadata["resolve"]["nodes"]
    .as_array()
    .into_iter()
    .flatten()
    .find(|node| node["id"] == root_id)
    .ok_or_else(|| eyre!("cargo metadata reports no dependencies for the generated crate"))?;

  dependencies
    .iter()
    .map(|dependency| {
      // The declared dependency names the package; the resolved one says which version and where.
      let declared = packages[root_id]["dependencies"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|declared| declared["rename"].as_str().or(declared["name"].as_str()) == Some(&dependency.key))
        .ok_or_else(|| eyre!("cargo metadata does not list the dependency '{}'", dependency.key))?;
      let resolved = root_node["deps"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|resolved| {
          resolved["pkg"]
            .as_str()
            .and_then(|id| packages.get(id))
            .is_some_and(|package| package["name"] == declared["name"])
        })
        .ok_or_else(|| eyre!("cargo metadata did not resolve the dependency '{}'", dependency.key))?;

      let package = packages[resolved["pkg"].as_str().unwrap_or_default()];
      let manifest_path = Path::new(package["manifest_path"].as_str().unwrap_or_default());
      Ok(LocatedLibrary {
        extern_name: resolved["name"].as_str().unwrap_or_default().to_string(),
        directory: manifest_path.parent().unwrap_or(manifest_path).to_path_buf(),
      })
    })
    .collect()
}

fn read_library_manifest(crate_dir: &Path) -> Result<LibraryManifest> {
  let path = crate_dir.join(LIBRARY_MANIFEST_FILE);
  let contents = fs::read_to_string(&path).map_err(|_| {
    eyre!(
      "{} not found; create it with `kahuna-compiler manifest {}`",
      path.display(),
      crate_dir.display()
    )
  })?;
  let manifest: LibraryManifest = serde_json::from_str(&contents).wrap_err_with(|| format!("Cannot parse {}", path.display()))?;
  ensure!(
    manifest.format_version == FORMAT_VERSION,
    "{} has format version {}, but this compiler reads version {FORMAT_VERSION}",
    path.display(),
    manifest.format_version
  );
  Ok(manifest)
}

fn unit_spec(unit: &UnitEntry, extern_name: &str, short_name: &str) -> Result<UnitSpec> {
  let (inputs, outputs): (Vec<&PortEntry>, Vec<&PortEntry>) =
    unit.ports.iter().partition(|port| port.direction == PortDirection::Input);
  let call_style = match unit.kind {
    UnitKind::Module => CallStyle::Module,
    UnitKind::Converter => CallStyle::Converter,
    UnitKind::Region => CallStyle::Region,
    UnitKind::ValueOperator => {
      ensure!(
        unit.type_parameters.is_empty(),
        "operators with type parameters ({}) can't be used in patches yet",
        unit.type_parameters.join(", ")
      );
      CallStyle::ValueOperator { fold: unit.fold }
    }
  };
  let port_spec = |port: &PortEntry| match unit.kind {
    UnitKind::Module | UnitKind::Converter | UnitKind::Region => struct_unit_port_spec(port, &unit.rust_path, extern_name),
    UnitKind::ValueOperator => operator_port_spec(port, unit.fold),
  };

  Ok(UnitSpec {
    short_name: short_name.to_string(),
    type_path: format!("{extern_name}::{}", unit.rust_path),
    call_style,
    inputs: inputs.into_iter().map(port_spec).collect::<Result<_>>()?,
    outputs: outputs.into_iter().map(port_spec).collect::<Result<_>>()?,
    range_rule: unit.range_rule.clone(),
  })
}

/// Modules, converters and regions. A port can carry any type the unit's library defines or uses; the unit macro
/// has checked that it may travel through a cable, and defines the alias this names it with.
fn struct_unit_port_spec(port: &PortEntry, unit_rust_path: &str, extern_name: &str) -> Result<PortSpec> {
  let stream_type = port
    .stream_type
    .ok_or_else(|| eyre!("port '{}' has no stream type", port.name))?;
  let kind = match stream_type {
    StreamType::Event => ValueKind::Events,
    StreamType::Signal => ValueKind::Signal,
    StreamType::Parameter => ValueKind::Parameter,
  };
  // Only parameters with a default or declared `Option<T>` can stay unconnected; their constructor argument is an Option.
  let arity = match (port.direction, stream_type, port.required) {
    (PortDirection::Input, StreamType::Parameter, Some(false)) => Arity::Optional,
    _ => Arity::Required,
  };
  Ok(PortSpec {
    name: port.name.clone(),
    kind,
    value_type: value_type(port, unit_rust_path, extern_name)?,
    arity,
    min_connections: 0,
    default: None,
    unit_default: literal_default(port),
    range: port.range.map(ValueRange),
  })
}

fn literal_default(port: &PortEntry) -> Option<Constant> {
  let flag = port.default.as_ref().and_then(|default| default.as_bool()).map(Constant::Bool);
  flag.or_else(|| numeric_default(port).map(Constant::Number))
}

fn numeric_default(port: &PortEntry) -> Option<f32> {
  port.default.as_ref().and_then(|default| default.as_f64()).map(|default| default as f32)
}

/// The manifest is a file that can be edited, and the generator writes this path into Rust code unchecked.
fn value_type(port: &PortEntry, unit_rust_path: &str, extern_name: &str) -> Result<ValueType> {
  let (module_path, struct_name) = match unit_rust_path.rsplit_once("::") {
    Some((module_path, struct_name)) => (Some(module_path), struct_name),
    None => (None, unit_rust_path),
  };
  let alias = port_value_alias(struct_name, &port.name);
  let path = match module_path {
    Some(module_path) => format!("{extern_name}::{module_path}::{alias}"),
    None => format!("{extern_name}::{alias}"),
  };
  ensure!(syn::parse_str::<syn::Path>(&path).is_ok(), "port '{}' has the invalid value type path '{path}'", port.name);

  Ok(ValueType { name: type_name(&port.value_type), path })
}

/// `Unipolar`, `Bipolar` and `Frequency` are `f32`, and ports with any of them connect to each other.
fn type_name(value_type: &str) -> String {
  match value_type {
    "Unipolar" | "Bipolar" | "Frequency" => "f32".to_string(),
    other => other.to_string(),
  }
}

/// So far the generator handles value operators whose ports are all `f32`, with fixed inputs or
/// one folded input. Their ports carry an audio signal or a parameter, whichever is connected.
fn operator_port_spec(port: &PortEntry, fold: bool) -> Result<PortSpec> {
  ensure!(
    port.value_type == "f32",
    "port '{}' has type '{}'; patches support value operators with f32 ports only yet",
    port.name,
    port.value_type
  );
  let arity = match (port.direction, port.min_connections, port.required) {
    (PortDirection::Input, Some(_), _) => {
      ensure!(fold, "port '{}' takes a list; patches support folded variadic inputs only yet", port.name);
      Arity::Variadic
    }
    (PortDirection::Input, None, Some(false)) => Arity::Optional,
    _ => Arity::Required,
  };
  Ok(PortSpec {
    name: port.name.clone(),
    kind: ValueKind::Number,
    value_type: ValueType::f32(),
    arity,
    min_connections: port.min_connections.unwrap_or(0),
    default: numeric_default(port),
    unit_default: None,
    range: port.range.map(ValueRange),
  })
}

/// Shared by the tests of other compilation steps.
#[cfg(test)]
pub mod test_support {
  use std::sync::OnceLock;

  use super::*;

  /// The catalog every instrument starts from: `kahuna-std` only.
  /// Resolved once per test run, since it runs `cargo metadata`.
  pub fn std_catalog() -> &'static StaticCatalog {
    static CATALOG: OnceLock<StaticCatalog> = OnceLock::new();
    CATALOG.get_or_init(|| {
      let directory = std::env::temp_dir().join(format!("kahuna-std-catalog-{}", std::process::id()));
      let metadata = "name = \"std-catalog\"\nhandle = \"std-catalog\"\ncreator = \"kahuna-studio\"\nversion = \"0.1.0\"\nkahuna = \"0.1\"\n".parse::<InstrumentMetadata>().unwrap();
      resolve_libraries(&metadata, &directory).unwrap().catalog
    })
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use kahuna_patch::catalog::UnitCatalog;

  fn metadata() -> InstrumentMetadata {
    "name = \"bare-synth\"\nhandle = \"bare-synth\"\ncreator = \"kahuna-studio\"\nversion = \"0.1.0\"\nkahuna = \"0.1\"\n".parse::<InstrumentMetadata>().unwrap()
  }

  fn scratch_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("kahuna-library-resolver-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    dir
  }

  fn resolve(name: &str) -> ResolvedLibraries {
    resolve_libraries(&metadata(), &scratch_dir(name)).unwrap()
  }

  fn dependency(key: &str) -> LibraryDependency {
    LibraryDependency { key: key.to_string(), specification: toml::Value::String(String::new()) }
  }

  /// A manifest with one module per id, as it could be read from a file.
  fn manifest(ids: &[&str]) -> LibraryManifest {
    let units = ids
      .iter()
      .map(|id| format!("{{ \"id\": \"{id}\", \"kind\": \"module\", \"rust_path\": \"{id}\", \"ports\": [] }}"))
      .collect::<Vec<_>>()
      .join(",");
    serde_json::from_str(&format!("{{ \"format_version\": {FORMAT_VERSION}, \"units\": [{units}] }}")).unwrap()
  }

  fn parameter_port(name: &str, value_type: &str, required: Option<bool>) -> PortEntry {
    serde_json::from_value(serde_json::json!({
      "name": name,
      "direction": "input",
      "stream_type": "parameter",
      "value_type": value_type,
      "required": required,
    }))
    .unwrap()
  }

  #[test]
  fn a_port_names_its_value_type_through_the_alias_of_its_unit() {
    let port = parameter_port("color", "NoiseColor", Some(false));

    let spec = struct_unit_port_spec(&port, "modules::noise::Noise", "kahuna_std").unwrap();

    assert_eq!(spec.kind, ValueKind::Parameter);
    assert_eq!(spec.arity, Arity::Optional);
    assert_eq!(spec.value_type.name, "NoiseColor");
    assert_eq!(spec.value_type.path, "kahuna_std::modules::noise::NoiseColorValue");
  }

  #[test]
  fn the_alias_of_a_unit_at_the_library_root_has_no_module() {
    let port = parameter_port("color", "NoiseColor", Some(true));

    let spec = struct_unit_port_spec(&port, "Noise", "kahuna_std").unwrap();

    assert_eq!(spec.arity, Arity::Required);
    assert_eq!(spec.value_type.path, "kahuna_std::NoiseColorValue");
  }

  #[test]
  fn unipolar_and_bipolar_are_f32() {
    let value_type = |name: &str| struct_unit_port_spec(&parameter_port("level", name, Some(true)), "Unit", "lib").unwrap().value_type;

    assert!(value_type("Unipolar").matches(&value_type("Bipolar")));
    assert!(value_type("Unipolar").matches(&value_type("f32")));
    assert!(value_type("Frequency").matches(&value_type("Unipolar")));
    assert!(!value_type("Unipolar").matches(&value_type("bool")));
  }

  #[test]
  fn an_edited_manifest_cannot_put_invalid_rust_into_the_generated_code() {
    let port = parameter_port("color", "NoiseColor", Some(false));

    assert!(struct_unit_port_spec(&port, "not a path", "kahuna_std").is_err());
  }

  #[test]
  fn instrument_without_libraries_gets_the_std_units() {
    let resolved = resolve("bare");

    for unit in ["kahuna-std/sine", "kahuna-std/adsr", "kahuna-std/multiply", "kahuna-std/to-freq", "kahuna-std/to-gate"] {
      assert!(resolved.catalog.find(unit).is_some(), "{unit} is missing from the catalog");
    }
  }

  #[test]
  fn units_keep_their_id_as_short_name_when_no_other_library_uses_it() {
    let resolved = resolve("short-names");

    let short_name = |unit: &str| resolved.catalog.find(unit).unwrap().short_name.clone();
    assert_eq!(short_name("kahuna-std/adsr"), "adsr");
    assert_eq!(short_name("kahuna-std/sine"), "sine");
    assert_eq!(short_name("kahuna-std/to-freq"), "to-freq");
    assert_eq!(short_name("kahuna-std/scale-offset"), "scale-offset");
  }

  #[test]
  fn libraries_that_share_an_id_get_it_prefixed_with_their_name() {
    let dependencies = [dependency("kahuna-std"), dependency("my-effects")];
    let manifests = [manifest(&["sine", "adsr"]), manifest(&["sine", "chorus"])];

    let names = short_names(&dependencies, &manifests);

    assert_eq!(names["kahuna-std/sine"], "kahuna-std_sine");
    assert_eq!(names["my-effects/sine"], "my-effects_sine");
    assert_eq!(names["kahuna-std/adsr"], "adsr", "ids that are not shared stay as they are");
    assert_eq!(names["my-effects/chorus"], "chorus");
  }

  #[test]
  fn rejects_a_manifest_that_uses_an_id_twice() {
    let error = validate_unit_ids("my-effects", &manifest(&["osc", "osc"])).unwrap_err();

    let message = format!("{error}");
    assert!(message.contains("'my-effects'") && message.contains("'osc' appears more than once"), "{message}");
  }

  #[test]
  fn rejects_manifest_ids_that_do_not_match_the_pattern() {
    for id in ["Osc", "osc_a", "1osc", "osc-", ""] {
      let error = validate_unit_ids("my-effects", &manifest(&[id])).unwrap_err();

      let message = format!("{error}");
      assert!(message.contains(&format!("unit id '{id}'")) && message.contains("does not match"), "{message}");
    }
  }

  #[test]
  fn reports_a_library_without_manifest() {
    let error = read_library_manifest(&scratch_dir("no-manifest")).unwrap_err();

    assert!(format!("{error}").contains("kahuna-library.json not found"), "{error}");
  }

  #[test]
  fn finds_the_std_units() {
    let resolved = resolve("found");
    let catalog = &resolved.catalog;

    let envelope = catalog.find("kahuna-std/adsr").expect("std module");
    assert_eq!(envelope.type_path, "kahuna_std::modules::adsr_envelope::AdsrEnvelope");
    assert_eq!(envelope.inputs[0].arity, Arity::Required);
    assert_eq!(envelope.inputs[1].arity, Arity::Optional);
    assert_eq!(envelope.outputs[0].kind, ValueKind::Signal);

    let gate = catalog.find("kahuna-std/to-gate").expect("converter");
    assert_eq!(gate.type_path, "kahuna_std::converters::midi_event_to_gate_parameter::MidiEventToGateParameter");
    assert!(matches!(gate.call_style, CallStyle::Converter));

    let multiply = catalog.find("kahuna-std/multiply").expect("value operator");
    assert!(matches!(multiply.call_style, CallStyle::ValueOperator { fold: true }));
    assert_eq!(multiply.inputs[0].kind, ValueKind::Number);
    assert_eq!(multiply.inputs[0].arity, Arity::Variadic);
    assert_eq!(multiply.inputs[0].min_connections, 2);
    let scale_offset = catalog.find("kahuna-std/scale-offset").expect("value operator");
    assert_eq!(scale_offset.inputs[1].default, Some(1.0));
  }

  #[test]
  fn reports_units_patches_cannot_use_yet_as_warnings() {
    let resolved = resolve("unsupported");

    let unsupported = resolved
      .unsupported_units
      .iter()
      .map(|report| report.split(':').next().unwrap())
      .collect::<Vec<_>>();
    assert_eq!(
      unsupported,
      [
        "kahuna-std/greater",
        "kahuna-std/greater-or-equal",
        "kahuna-std/less",
        "kahuna-std/less-or-equal",
        "kahuna-std/select",
      ]
    );
    assert!(resolved.catalog.find("kahuna-std/select").is_none());
  }

  #[test]
  fn writes_the_project_with_absolute_paths_in_its_own_workspace() {
    let output_dir = scratch_dir("generated");

    resolve_libraries(&metadata(), &output_dir).unwrap();

    let cargo_toml: toml::Table = fs::read_to_string(output_dir.join("rust/Cargo.toml")).unwrap().parse().unwrap();
    assert!(cargo_toml.contains_key("workspace"));
    let std_path = cargo_toml["dependencies"][STD_LIBRARY]["path"].as_str().unwrap();
    assert_eq!(Path::new(std_path), std_library_dir().canonicalize().unwrap());
  }

  #[test]
  fn rejects_libraries_before_writing_anything() {
    let output_dir = scratch_dir("rejected");
    let mut metadata = metadata();
    metadata.libraries.insert(
      "envelopes".to_string(),
      toml::Value::Table(toml::Table::from_iter([("path".to_string(), "../envelopes".into())])),
    );

    let error = resolve_libraries(&metadata, &output_dir).unwrap_err();

    let message = format!("{error}");
    assert!(message.contains("[libraries]") && message.contains("not supported yet"), "{message}");
    assert!(message.contains("envelopes"), "{message}");
    assert!(!output_dir.exists(), "nothing is generated for an invalid instrument");
  }
}
