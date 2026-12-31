#!/usr/bin/env bash
# Builds the examples and the `engine-features` fixture, which has parameters, as CLAP and VST3 plugins and runs clap-validator and pluginval on them, first as they
# are released and then with a check that ends the process when the audio thread allocates. Linux only.
#
# Needs `clap-validator` and `pluginval` on the PATH, or their paths in CLAP_VALIDATOR and PLUGINVAL.
set -euo pipefail

clap_validator=${CLAP_VALIDATOR:-clap-validator}
pluginval=${PLUGINVAL:-pluginval}
repository=$(cd "$(dirname "$0")/.." && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

main() {
  cargo build --release --manifest-path "$repository/Cargo.toml" -p kahuna-compiler
  cp -r "$repository/examples/." "$work"
  cp -r "$repository/kahuna-compiler/tests/fixtures/instruments/engine-features" "$work"
  for instrument in "$work"/*/; do
    build_plugins "$instrument"
    validate "$instrument"
    replace_with_allocation_checked_library "$instrument"
    validate "$instrument"
  done
}

build_plugins() {
  "$repository/target/release/kahuna-compiler" build "$1" --target clap --target vst3
}

validate() {
  local handle
  handle=$(basename "$1")
  "$clap_validator" validate "$1.kahuna/bin/$handle.clap"
  "$pluginval" --strictness-level 8 --skip-gui-tests --validate "$1.kahuna/bin/$handle.vst3"
}

# The compiler only builds releases, so cargo builds the generated plugin crate again with the check and
# the result takes the place of the library in both bundles.
replace_with_allocation_checked_library() {
  local handle project bin
  handle=$(basename "$1")
  project="$1.kahuna/rust"
  bin="$1.kahuna/bin"
  CARGO_PROFILE_RELEASE_DEBUG_ASSERTIONS=true cargo build --release \
    --manifest-path "$project/plugin/Cargo.toml" --features kahuna-plugin/assert_process_allocs
  local library="$project/target/release/lib${handle//-/_}_plugin.so"
  cp "$library" "$bin/$handle.clap"
  cp "$library" "$bin/$handle.vst3/Contents/$(uname -m)-linux/$handle.so"
}

main
