//! Turns the dynamic library of a plugin crate into what hosts load from their plugin folders, in
//! `{output_dir}/bin/`:
//!
//! | | CLAP | VST3 |
//! |---|---|---|
//! | Linux | `{handle}.clap` | `{handle}.vst3/Contents/{arch}-linux/{handle}.so` |
//! | Windows | `{handle}.clap` | `{handle}.vst3/Contents/{arch}-win/{handle}.vst3` |
//! | macOS | `{handle}.clap/Contents/MacOS/{handle}` | `{handle}.vst3/Contents/MacOS/{handle}` |
//!
//! On macOS both are bundles with `Info.plist` and `PkgInfo`, signed ad hoc: without a signature, Apple
//! Silicon loads no code.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use eyre::{ensure, eyre, Result, WrapErr};

use crate::compilation_steps::output_files::output_files::BIN_DIR;
use kahuna_patch::instrument::InstrumentMetadata;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PluginFormat {
  Clap,
  Vst3,
}

impl PluginFormat {
  fn extension(self) -> &'static str {
    match self {
      PluginFormat::Clap => "clap",
      PluginFormat::Vst3 => "vst3",
    }
  }
}

/// The system a bundle is for, named as in `std::env::consts`.
#[derive(Debug, Clone, Copy)]
pub struct Platform {
  pub os: &'static str,
  pub arch: &'static str,
}

impl Platform {
  /// The system the compiler runs on, which is the one cargo builds for.
  pub fn host() -> Self {
    Self { os: std::env::consts::OS, arch: std::env::consts::ARCH }
  }
}

/// Packs `library` as a plugin of `format` into `{output_dir}/bin/` and returns the path of the file or
/// directory to copy into the plugin folder. The plugin of an earlier build is replaced; it is assembled
/// next to it first, so a failure leaves the earlier one.
pub fn install_plugin(
  library: &Path,
  output_dir: &Path,
  metadata: &InstrumentMetadata,
  format: PluginFormat,
  platform: Platform,
) -> Result<PathBuf> {
  let file_name = format!("{}.{}", metadata.handle, format.extension());
  let bin_dir = output_dir.join(BIN_DIR);
  let destination = bin_dir.join(&file_name);
  let staging = bin_dir.join(format!(".{file_name}.tmp"));
  remove_if_present(&staging)?;
  fs::create_dir_all(&bin_dir).wrap_err_with(|| format!("Cannot create {}", bin_dir.display()))?;

  assemble(library, &staging, metadata, format, platform)?;
  replace(&staging, &destination).wrap_err_with(|| {
    format!("Cannot write {}; if a host has loaded the plugin, close it and build again", destination.display())
  })?;
  Ok(destination)
}

fn assemble(library: &Path, bundle: &Path, metadata: &InstrumentMetadata, format: PluginFormat, platform: Platform) -> Result<()> {
  let handle = &metadata.handle;
  match (platform.os, format) {
    ("macos", _) => {
      let contents = bundle.join("Contents");
      copy_library(library, &contents.join("MacOS").join(handle))?;
      write_file(&contents.join("Info.plist"), &info_plist(metadata))?;
      write_file(&contents.join("PkgInfo"), "BNDL????")?;
      sign(bundle)
    }
    (_, PluginFormat::Clap) => copy_library(library, bundle),
    ("windows", PluginFormat::Vst3) => {
      let directory = format!("{}-win", windows_architecture(platform.arch)?);
      copy_library(library, &bundle.join("Contents").join(directory).join(format!("{handle}.vst3")))
    }
    (os, PluginFormat::Vst3) => {
      let directory = format!("{}-{os}", platform.arch);
      copy_library(library, &bundle.join("Contents").join(directory).join(format!("{handle}.so")))
    }
  }
}

/// The names VST3 gives the processors on Windows.
fn windows_architecture(arch: &str) -> Result<&'static str> {
  match arch {
    "x86_64" => Ok("x86_64"),
    "aarch64" => Ok("arm64"),
    "x86" => Ok("x86"),
    other => Err(eyre!("VST3 plugins for Windows on '{other}' are not supported")),
  }
}

fn copy_library(library: &Path, destination: &Path) -> Result<()> {
  create_parent(destination)?;
  fs::copy(library, destination)
    .wrap_err_with(|| format!("Cannot copy {} to {}", library.display(), destination.display()))?;
  Ok(())
}

fn info_plist(metadata: &InstrumentMetadata) -> String {
  let InstrumentMetadata { name, creator_handle, handle, version, .. } = metadata;
  let name = escape_xml(name);
  format!(
    r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleExecutable</key>
  <string>{handle}</string>
  <key>CFBundleIdentifier</key>
  <string>{creator_handle}.{handle}</string>
  <key>CFBundleName</key>
  <string>{name}</string>
  <key>CFBundlePackageType</key>
  <string>BNDL</string>
  <key>CFBundleSignature</key>
  <string>????</string>
  <key>CFBundleShortVersionString</key>
  <string>{version}</string>
  <key>CFBundleVersion</key>
  <string>{version}</string>
</dict>
</plist>
"#
  )
}

fn escape_xml(text: &str) -> String {
  text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// Only macOS can sign, and only there a bundle for macOS is built.
fn sign(bundle: &Path) -> Result<()> {
  if !cfg!(target_os = "macos") {
    return Ok(());
  }
  let status = Command::new("codesign")
    .args(["--force", "--sign", "-"])
    .arg(bundle)
    .status()
    .wrap_err("Cannot run codesign")?;
  ensure!(status.success(), "codesign failed on {}: {status}", bundle.display());
  Ok(())
}

/// Moves `staging` to `destination`. A directory cannot be renamed onto another one, so the old plugin is
/// moved aside first, and back if the new one cannot take its place.
fn replace(staging: &Path, destination: &Path) -> Result<()> {
  let mut aside = staging.as_os_str().to_owned();
  aside.push(".old");
  let aside = PathBuf::from(aside);
  remove_if_present(&aside)?;

  let replaces = destination.exists();
  if replaces {
    fs::rename(destination, &aside)?;
  }
  if let Err(error) = fs::rename(staging, destination) {
    if replaces {
      fs::rename(&aside, destination)?;
    }
    return Err(error.into());
  }
  // The new plugin is in place; a leftover is removed by the next build.
  let _ = remove_if_present(&aside);
  Ok(())
}

fn remove_if_present(path: &Path) -> Result<()> {
  let removed = if path.is_dir() {
    fs::remove_dir_all(path)
  } else if path.exists() {
    fs::remove_file(path)
  } else {
    return Ok(());
  };
  removed.wrap_err_with(|| format!("Cannot remove {}", path.display()))
}

fn write_file(path: &Path, contents: &str) -> Result<()> {
  create_parent(path)?;
  fs::write(path, contents).wrap_err_with(|| format!("Cannot write {}", path.display()))
}

fn create_parent(path: &Path) -> Result<()> {
  if let Some(directory) = path.parent() {
    fs::create_dir_all(directory).wrap_err_with(|| format!("Cannot create {}", directory.display()))?;
  }
  Ok(())
}

#[cfg(test)]
mod tests {
  use super::*;

  const LINUX: Platform = Platform { os: "linux", arch: "x86_64" };
  const WINDOWS: Platform = Platform { os: "windows", arch: "x86_64" };
  const MACOS: Platform = Platform { os: "macos", arch: "aarch64" };

  fn metadata() -> InstrumentMetadata {
    "name = \"Salt & Pepper\"\nhandle = \"my-synth\"\ncreator = \"jane\"\nversion = \"0.2.0\"\nkahuna = \"0.1\"\n".parse().unwrap()
  }

  /// A directory with a stand-in for the built library in it.
  fn output_dir(name: &str) -> (PathBuf, PathBuf) {
    let dir = std::env::temp_dir().join(format!("kahuna-plugin-bundle-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let library = dir.join("library");
    fs::write(&library, "code").unwrap();
    (dir, library)
  }

  fn install(name: &str, format: PluginFormat, platform: Platform) -> PathBuf {
    let (dir, library) = output_dir(name);
    install_plugin(&library, &dir, &metadata(), format, platform).unwrap()
  }

  fn read(path: PathBuf) -> String {
    fs::read_to_string(path).unwrap()
  }

  #[test]
  fn a_clap_plugin_is_a_single_file_outside_macos() {
    for (name, platform) in [("clap-linux", LINUX), ("clap-windows", WINDOWS)] {
      let plugin = install(name, PluginFormat::Clap, platform);

      assert!(plugin.ends_with("bin/my-synth.clap"));
      assert_eq!(read(plugin), "code");
    }
  }

  #[test]
  fn a_vst3_plugin_keeps_the_library_in_the_directory_of_its_platform() {
    let linux = install("vst3-linux", PluginFormat::Vst3, LINUX);
    let windows = install("vst3-windows", PluginFormat::Vst3, WINDOWS);

    assert_eq!(read(linux.join("Contents/x86_64-linux/my-synth.so")), "code");
    assert_eq!(read(windows.join("Contents/x86_64-win/my-synth.vst3")), "code");
  }

  // The stand-in library cannot be signed, which happens on macOS only.
  #[cfg(not(target_os = "macos"))]
  #[test]
  fn on_macos_both_formats_are_bundles() {
    for (name, format) in [("clap-macos", PluginFormat::Clap), ("vst3-macos", PluginFormat::Vst3)] {
      let plugin = install(name, format, MACOS);

      assert_eq!(read(plugin.join("Contents/MacOS/my-synth")), "code");
      assert_eq!(read(plugin.join("Contents/PkgInfo")), "BNDL????");
      let info = read(plugin.join("Contents/Info.plist"));
      assert!(info.contains("<string>jane.my-synth</string>"), "{info}");
      assert!(info.contains("<string>Salt &amp; Pepper</string>"), "{info}");
    }
  }

  #[test]
  fn installing_again_replaces_the_plugin_and_leaves_nothing_else() {
    for format in [PluginFormat::Clap, PluginFormat::Vst3] {
      let (dir, library) = output_dir(&format!("replace-{}", format.extension()));
      install_plugin(&library, &dir, &metadata(), format, LINUX).unwrap();
      fs::write(&library, "newer code").unwrap();

      let plugin = install_plugin(&library, &dir, &metadata(), format, LINUX).unwrap();

      let installed = if format == PluginFormat::Clap { plugin } else { plugin.join("Contents/x86_64-linux/my-synth.so") };
      assert_eq!(read(installed), "newer code");
      assert_eq!(fs::read_dir(dir.join(BIN_DIR)).unwrap().count(), 1);
    }
  }

  #[test]
  fn a_missing_library_leaves_the_plugin_of_the_earlier_build() {
    let (dir, library) = output_dir("keeps");
    let plugin = install_plugin(&library, &dir, &metadata(), PluginFormat::Clap, LINUX).unwrap();

    let error = install_plugin(&dir.join("nowhere"), &dir, &metadata(), PluginFormat::Clap, LINUX).unwrap_err();

    assert!(format!("{error:#}").contains("nowhere"), "{error:#}");
    assert_eq!(read(plugin), "code");
  }
}
