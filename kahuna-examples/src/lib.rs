//! The example instruments of the repository (`examples/`), embedded in the binary.
//!
//! Every example is embedded as a whole directory, so files that join `instrument.toml` and
//! `patch.json` later (user interfaces, local units) come along without changes here. A tool that
//! depends on this crate gets examples that match the format of the `kahuna-patch` revision it uses.

use include_dir::{Dir, include_dir};
use kahuna_patch::instrument::{INSTRUMENT_FILE, InstrumentMetadata};
use std::io;
use std::path::Path;

static EXAMPLES: Dir<'static> = include_dir!("$CARGO_MANIFEST_DIR/../examples");

/// An example instrument: its metadata and its files.
#[derive(Debug, Clone)]
pub struct Example {
  pub metadata: InstrumentMetadata,
  directory: &'static Dir<'static>,
}

/// All examples, ordered by handle.
pub fn examples() -> Vec<Example> {
  let mut examples: Vec<Example> = EXAMPLES.dirs().map(example_in).collect();
  examples.sort_by(|a, b| a.metadata.handle.cmp(&b.metadata.handle));
  examples
}

/// The example with this handle, if there is one.
pub fn example(handle: &str) -> Option<Example> {
  examples().into_iter().find(|example| example.metadata.handle == handle)
}

impl Example {
  /// Writes the files of the example into `target`, which is created if needed. Files that exist
  /// are overwritten, other files in `target` stay.
  pub fn write_to(&self, target: &Path) -> io::Result<()> {
    std::fs::create_dir_all(target)?;
    write_directory(self.directory, self.directory.path(), target)
  }
}

fn example_in(directory: &'static Dir<'static>) -> Example {
  let file = directory
    .get_file(directory.path().join(INSTRUMENT_FILE))
    .unwrap_or_else(|| panic!("Example {} has no {INSTRUMENT_FILE}", directory.path().display()));
  let contents = file.contents_utf8().expect("instrument.toml is UTF-8");
  let metadata = contents
    .parse::<InstrumentMetadata>()
    .unwrap_or_else(|error| panic!("Example {} is invalid: {error}", directory.path().display()));
  Example { metadata, directory }
}

fn write_directory(directory: &Dir<'_>, root: &Path, target: &Path) -> io::Result<()> {
  for file in directory.files() {
    let destination = target.join(file.path().strip_prefix(root).expect("file is inside its directory"));
    if let Some(parent) = destination.parent() {
      std::fs::create_dir_all(parent)?;
    }
    std::fs::write(destination, file.contents())?;
  }
  for child in directory.dirs() {
    write_directory(child, root, target)?;
  }
  Ok(())
}

#[cfg(test)]
mod tests {
  use super::*;
  use std::fs;

  #[test]
  fn lists_every_example_directory_ordered_by_handle() {
    let handles: Vec<String> = examples().into_iter().map(|example| example.metadata.handle).collect();
    let mut expected: Vec<String> = fs::read_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../examples"))
      .unwrap()
      .map(|entry| entry.unwrap().file_name().to_string_lossy().to_string())
      .collect();
    expected.sort();

    assert_eq!(handles, expected);
  }

  #[test]
  fn directory_name_and_handle_agree() {
    for example in examples() {
      let directory_name = example.directory.path().file_name().unwrap().to_string_lossy().to_string();
      assert_eq!(directory_name, example.metadata.handle);
    }
  }

  #[test]
  fn every_example_states_the_toolchain_it_requires() {
    for example in examples() {
      assert!(example.metadata.toolchain_requirement.is_some(), "{} has no `kahuna` key", example.metadata.handle);
    }
  }

  #[test]
  fn finds_an_example_by_handle() {
    assert_eq!(example("aurora-veil").unwrap().metadata.name, "Aurora Veil");
    assert!(example("missing").is_none());
  }

  #[test]
  fn writes_all_files_of_the_example_directory() {
    let target = std::env::temp_dir().join(format!("kahuna-examples-test-{}", std::process::id()));
    let _ = fs::remove_dir_all(&target);

    example("nebula-stack").unwrap().write_to(&target).unwrap();

    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../examples/nebula-stack");
    assert_eq!(files_below(&target), files_below(&source));
    for relative in files_below(&source) {
      assert_eq!(fs::read(target.join(&relative)).unwrap(), fs::read(source.join(&relative)).unwrap());
    }
    fs::remove_dir_all(&target).unwrap();
  }

  fn files_below(directory: &Path) -> Vec<String> {
    let mut files = Vec::new();
    collect(directory, directory, &mut files);
    files.sort();
    files
  }

  fn collect(root: &Path, directory: &Path, files: &mut Vec<String>) {
    for entry in fs::read_dir(directory).unwrap() {
      let path = entry.unwrap().path();
      if path.is_dir() {
        collect(root, &path, files);
      } else {
        files.push(path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/"));
      }
    }
  }
}
