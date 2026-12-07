//! The instruments in `examples/` compile to Rust against the units of kahuna-std.

use kahuna_compiler::pipeline::generate_instrument_crate;
use std::fs;
use std::path::{Path, PathBuf};

fn examples() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../examples")
}

#[test]
fn every_example_instrument_generates_a_crate() {
    let instruments = fs::read_dir(examples())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.join("instrument.toml").is_file())
        .collect::<Vec<_>>();
    assert!(!instruments.is_empty(), "there are no example instruments in {}", examples().display());

    for instrument in instruments {
        let output = std::env::temp_dir().join(format!("kahuna-example-{}-{}", instrument.file_name().unwrap().to_string_lossy(), std::process::id()));
        let _ = fs::remove_dir_all(&output);

        let generated = generate_instrument_crate(&instrument, &output)
            .unwrap_or_else(|error| panic!("{} does not compile: {error:#}", instrument.display()));

        let patch = fs::read_to_string(generated.crate_dir.join("src/patch.rs")).unwrap();
        assert!(patch.contains("impl KahunaPatch for Patch"), "{} has no patch", instrument.display());
        let _ = fs::remove_dir_all(&output);
    }
}
