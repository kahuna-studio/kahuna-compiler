//! The metadata of an instrument: the contents of `instrument.toml`.

use eyre::{Result, WrapErr, ensure};
use semver::{Version, VersionReq};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;
use std::str::FromStr;

/// The file in an instrument directory that holds its metadata.
pub const INSTRUMENT_FILE: &str = "instrument.toml";

/// Parsed and validated `instrument.toml`. Deserializing validates, so a value of this type is
/// always valid when it was read.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", try_from = "InstrumentFile")]
pub struct InstrumentMetadata {
  /// The name shown to people.
  pub name: String,
  /// The technical name, in kebab case: the generated crate and the executable are called like this.
  pub handle: String,
  /// Who made the instrument, in kebab case.
  #[serde(rename = "creator")]
  pub creator_handle: String,
  pub version: Version,
  /// The Kahuna versions that can build this instrument, e.g. `kahuna = "0.1"`. Without it, every
  /// version tries. Parsing doesn't compare it with anything, see [`InstrumentMetadata::from_dir_for_toolchain`].
  #[serde(rename = "kahuna", skip_serializing_if = "Option::is_none")]
  pub toolchain_requirement: Option<VersionReq>,
  /// Unit libraries this instrument uses, written like Cargo dependencies
  /// (`kahuna-std = "0.1"`, `my-units = { path = "../my-units" }`, ...).
  /// `kahuna-std` is available to every instrument and not listed here.
  pub libraries: BTreeMap<String, toml::Value>,
}

impl InstrumentMetadata {
  /// What identifies the instrument: `{creator}/{handle}`.
  pub fn id(&self) -> String {
    format!("{}/{}", self.creator_handle, self.handle)
  }

  /// Reads `instrument.toml` from an instrument directory.
  pub fn from_dir(instrument_dir: &Path) -> Result<Self> {
    let path = instrument_dir.join(INSTRUMENT_FILE);
    parse_file(&path, &read_file(&path)?)
  }

  /// Like [`InstrumentMetadata::from_dir`], for a compiler of version `toolchain`: fails when the
  /// instrument requires another one. That is checked first, so an instrument written for a newer
  /// Kahuna, which may use keys this one doesn't know, is reported as a version mismatch.
  pub fn from_dir_for_toolchain(instrument_dir: &Path, toolchain: &Version) -> Result<Self> {
    let path = instrument_dir.join(INSTRUMENT_FILE);
    let contents = read_file(&path)?;
    ensure_toolchain_satisfies(&contents, toolchain).wrap_err_with(|| format!("Cannot use {}", path.display()))?;
    parse_file(&path, &contents)
  }
}

impl FromStr for InstrumentMetadata {
  type Err = toml::de::Error;

  fn from_str(contents: &str) -> Result<Self, Self::Err> {
    toml::from_str(contents)
  }
}

fn read_file(path: &Path) -> Result<String> {
  std::fs::read_to_string(path).wrap_err_with(|| format!("Cannot read {}", path.display()))
}

fn parse_file(path: &Path, contents: &str) -> Result<InstrumentMetadata> {
  contents.parse().wrap_err_with(|| format!("Cannot parse {}", path.display()))
}

/// A file whose requirement can't be read passes: parsing it reports what is wrong with it.
fn ensure_toolchain_satisfies(contents: &str, toolchain: &Version) -> Result<()> {
  match toml::from_str::<ToolchainKey>(contents) {
    Ok(ToolchainKey { kahuna: Some(requirement) }) => {
      ensure!(
        requirement.matches(toolchain),
        "the instrument requires Kahuna '{requirement}', but this is Kahuna {toolchain}"
      );
      Ok(())
    }
    _ => Ok(()),
  }
}

/// The part of `instrument.toml` that says whether the rest is meant for this toolchain.
#[derive(Deserialize)]
struct ToolchainKey {
  kahuna: Option<VersionReq>,
}

/// `instrument.toml` as written, before validation.
#[derive(Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
struct InstrumentFile {
  name: String,
  creator: String,
  handle: String,
  version: Version,
  kahuna: Option<VersionReq>,
  #[serde(default)]
  libraries: BTreeMap<String, toml::Value>,
}

impl TryFrom<InstrumentFile> for InstrumentMetadata {
  type Error = String;

  fn try_from(file: InstrumentFile) -> Result<Self, Self::Error> {
    if file.name.trim().is_empty() {
      return Err("name cannot be empty".to_string());
    }
    ensure_handle("creator", &file.creator)?;
    ensure_handle("handle", &file.handle)?;

    Ok(Self {
      name: file.name,
      handle: file.handle,
      creator_handle: file.creator,
      version: file.version,
      toolchain_requirement: file.kahuna,
      libraries: file.libraries,
    })
  }
}

fn ensure_handle(key: &str, handle: &str) -> Result<(), String> {
  if is_handle(handle) {
    Ok(())
  } else {
    Err(format!("{key} must be kebab case and start with a letter, got '{handle}'"))
  }
}

/// `[a-z][a-z0-9]*(-[a-z0-9]+)*`, the rule unit ids follow as well.
fn is_handle(text: &str) -> bool {
  text.starts_with(|character: char| character.is_ascii_lowercase())
    && text.split('-').all(|word| {
      !word.is_empty() && word.chars().all(|character| character.is_ascii_lowercase() || character.is_ascii_digit())
    })
}

#[cfg(test)]
mod tests {
  use super::*;

  const VALID: &str = "name = \"Aurora Veil\"\nhandle = \"aurora-veil\"\ncreator = \"kahuna-studio\"\nversion = \"0.1.0\"\n";

  fn parse(fields: &str) -> Result<InstrumentMetadata, String> {
    fields.parse::<InstrumentMetadata>().map_err(|error| error.to_string())
  }

  fn with(line: &str, replacement: &str) -> Result<InstrumentMetadata, String> {
    parse(&VALID.replace(line, replacement))
  }

  #[test]
  fn reads_the_metadata() {
    let metadata = parse(VALID).unwrap();
    assert_eq!(metadata.name, "Aurora Veil");
    assert_eq!(metadata.id(), "kahuna-studio/aurora-veil");
    assert_eq!(metadata.version, Version::new(0, 1, 0));
    assert!(metadata.libraries.is_empty(), "[libraries] is optional");
  }

  #[test]
  fn the_handle_is_required() {
    assert!(with("handle = \"aurora-veil\"\n", "").unwrap_err().contains("handle"));
  }

  #[test]
  fn an_empty_name_is_rejected() {
    assert!(with("Aurora Veil", " ").unwrap_err().contains("name cannot be empty"));
  }

  #[test]
  fn handles_must_be_kebab_case() {
    for handle in ["", "My Company", "my_company", "-me", "me-", "a--b", "1up"] {
      let error = with("kahuna-studio", handle).unwrap_err();
      assert!(error.contains("creator must be kebab case"), "{handle}: {error}");
      let error = with("\"aurora-veil\"", &format!("\"{handle}\"")).unwrap_err();
      assert!(error.contains("handle must be kebab case"), "{handle}: {error}");
    }
  }

  #[test]
  fn the_version_must_be_semver() {
    assert!(with("0.1.0", "1.0").is_err());
  }

  #[test]
  fn the_toolchain_requirement_is_optional() {
    assert_eq!(parse(VALID).unwrap().toolchain_requirement, None);
    let metadata = parse(&format!("{VALID}kahuna = \"0.1\"\n")).unwrap();
    assert_eq!(metadata.toolchain_requirement, Some(VersionReq::parse("0.1").unwrap()));
  }

  #[test]
  fn the_toolchain_requirement_must_be_a_semver_requirement() {
    let error = parse(&format!("{VALID}kahuna = \"latest\"\n")).unwrap_err();
    assert!(error.contains("kahuna"), "{error}");
  }

  #[test]
  fn a_satisfied_toolchain_requirement_passes() {
    for fields in [VALID.to_string(), format!("{VALID}kahuna = \"0.1\"\n")] {
      ensure_toolchain_satisfies(&fields, &Version::new(0, 1, 7)).unwrap();
    }
  }

  #[test]
  fn an_unsatisfied_toolchain_requirement_names_both_versions() {
    let fields = format!("{VALID}kahuna = \"0.2\"\nkey-of-a-newer-kahuna = true\n");
    let error = ensure_toolchain_satisfies(&fields, &Version::new(0, 1, 0)).unwrap_err().to_string();
    assert_eq!(error, "the instrument requires Kahuna '^0.2', but this is Kahuna 0.1.0");
  }

  #[test]
  fn unknown_keys_are_rejected() {
    let error = parse(&format!("{VALID}author = \"me\"\n")).unwrap_err();
    assert!(error.contains("author"), "{error}");
  }

  #[test]
  fn libraries_are_read_like_cargo_dependencies() {
    let metadata = parse(&format!("{VALID}\n[libraries]\nmy-effects = {{ path = \"../fx\" }}\n")).unwrap();
    assert_eq!(metadata.libraries["my-effects"]["path"].as_str(), Some("../fx"));
  }

  #[test]
  fn written_metadata_reads_back() {
    let metadata = parse(&format!("{VALID}kahuna = \"0.1\"\n")).unwrap();
    let written = toml::to_string(&metadata).unwrap();
    assert_eq!(written.parse::<InstrumentMetadata>().unwrap(), metadata);
  }
}
