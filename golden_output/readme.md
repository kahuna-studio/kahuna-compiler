# kahuna-synth — compiler target

Hand-written Rust code representing the desired output of the Kahuna compiler.
Once the compiler can produce equivalent code from Kahuna source, this directory is deleted.

## What it does

Polyphonic sine oscillator controlled by MIDI, with a gate envelope, running via cpal.

```
MIDI In ──┬──► SineOsc ──────────► Multiply ──► Audio Out
          └──► GateEnvelope ──────►
```

## Prerequisites

- Rust toolchain (`rustup.rs`)
- On Linux: `sudo apt install libasound2-dev`
- A MIDI keyboard or virtual MIDI port (optional — no sound without MIDI input)

## Run

```
cargo run
```

Connect a MIDI keyboard, play notes.

## Plugin

`plugin/` makes the same patch a CLAP and VST3 plugin. From the root of the repository:

```
cargo build --release -p kahuna-synth-plugin
```

Until the compiler bundles plugins, copy the library into place by hand. On Linux:

```
cp target/release/libkahuna_synth_plugin.so ~/.clap/kahuna-synth.clap
mkdir -p ~/.vst3/kahuna-synth.vst3/Contents/x86_64-linux
cp target/release/libkahuna_synth_plugin.so ~/.vst3/kahuna-synth.vst3/Contents/x86_64-linux/kahuna-synth.so
```

On Windows, `target\release\kahuna_synth_plugin.dll` renamed to `kahuna-synth.clap` goes to
`%LOCALAPPDATA%\Programs\Common\CLAP`, and renamed to `kahuna-synth.vst3` to
`%LOCALAPPDATA%\Programs\Common\VST3`. macOS needs a bundle directory, which is not covered here.

