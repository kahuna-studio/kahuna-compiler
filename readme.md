# Kahuna Compiler

The compiler of [Kahuna Studio](https://github.com/kahuna-studio/kahuna-studio), an application for building
electronic instruments by patching and exporting them as plugins or standalone programs. The Studio's readme has the
vision. This repository holds what is relevant for compiling.

The compiler turns a Kahuna instrument into a Rust crate that compiles to a standalone program or to CLAP and VST3
plugins, using units from Kahuna libraries.

---

## Current state

See [Kahuna Studio - current state](https://github.com/kahuna-studio/kahuna-studio#current-state)

---

## A personal playground

Kahuna is my personal audio playground: a place to explore how far a toolchain for electronic instruments can go,
from a language for describing signal processing to instruments that run as standalone programs and as plugins. It started as the design of an audio DSL and a compiler for it, and a good part of that work is in this
repository. There is no fixed roadmap; the list above is the direction I am heading in at the moment.

---

## What an instrument is

An instrument is a directory with two files and no code:

```
my-synth/
  instrument.toml     name, creator, handle, version, kahuna
  patch.json          the patch graph: units, and the cables between them
```

`instrument.toml` holds the metadata of the instrument:

```toml
name = "My Synth"
handle = "my-synth"
creator = "jane-doe"
version = "0.1.0"
kahuna = "0.1"
```

`kahuna` names the Kahuna versions that can build the instrument, written like the version of a Cargo
dependency (`"0.1"` is any 0.1.x). `build` and `live` refuse an instrument that requires another version.

The patch wires together units: modules (oscillators, envelopes, filters), converters (a MIDI event stream into a
frequency, a gate or the velocity of the last note) and value operators (multiply, mix, scale).

```
kahuna-compiler build my-synth/
```

writes the crate to `my-synth/.kahuna/rust/`, builds it with cargo and puts the executable in
`my-synth/.kahuna/bin/`. Everything in `.kahuna/` is generated and can be deleted at any time.

```
kahuna-compiler build my-synth/ --target clap --target vst3
```

builds plugins instead, to be copied into the plugin folders of the system. `--target standalone` is the default.

The format of `patch.json` is specified in [docs/patch-format.md](docs/patch-format.md), with a JSON Schema in
[schemas/patch.schema.json](schemas/patch.schema.json) (`kahuna-compiler schema` prints it).

`kahuna-compiler catalog my-synth/` prints the units, interfaces and merges a patch of the instrument can be made of,
with their ports, as JSON ([docs/catalog.md](docs/catalog.md)). `kahuna-compiler analyze my-synth/` checks a patch
from stdin and prints its errors and warnings as JSON, and with `--ranges` the values that can arrive at each port
([docs/analyze.md](docs/analyze.md)).

Input ports that have no cable can get a value in a `defaults` section of `patch.json`, e.g.
`"defaults": { "adsr_0.release": 1.5 }`. It replaces the default of the unit, and a cable to the port wins.
Cables can also modulate a port instead of feeding it ([docs/patch-format.md](docs/patch-format.md#edges)).

---

## Try it

You need a Rust toolchain. On Linux, `kahuna-runtime` needs the ALSA headers (`sudo apt install libasound2-dev`).

```
cargo run -p kahuna-compiler -- build kahuna-compiler/tests/fixtures/instruments/golden-synth \
  --output-dir /tmp/golden-synth
```

The golden synth is a polyphonic sine oscillator with a gate envelope. `--output-dir` keeps the generated files out of
the repository; without it they go to `.kahuna/` in the instrument directory. The first build compiles all
dependencies and takes a few minutes. When it is done, `build` prints where the executable is
(`/tmp/golden-synth/bin/golden-synth`) and how to run it. The executable first asks which audio output and
MIDI input to use. Then press Space to hear a few demo notes (an arpeggio and a chord) or play on a connected MIDI
keyboard: a key press sounds a sine with an envelope. Press Enter to quit.

A bigger example is `examples/nebula-stack`: a six-voice polyphonic synth (`kahuna-std/poly`) in which every voice runs
a five-voice unison stack (`kahuna-std/unison`) of detuned saw and square oscillators. An LFO and an envelope morph
between the two waveforms, a second envelope shapes the amplitude, a key-tracked low-pass filter sits behind the stack,
which the LFO and the envelope modulate (as they modulate the pulse width of the square wave), and a 3 Hz LFO adds a
tremolo. Build it the same way:

```
cargo run -p kahuna-compiler -- build examples/nebula-stack --output-dir /tmp/nebula-stack
/tmp/nebula-stack/bin/nebula-stack
```

`examples/event-horizon` is a psytrance lead: four voices, each a seven-voice unison stack with three layers (a saw, a
square and a saw one octave up). The octave layer is chopped by a 10 Hz square-wave gate, which gives the rolling top
end; a slow LFO and a short "bite" envelope morph the body between saw and square. The filter follows the key, and the bite
envelope sweeps it. The gate rate is fixed at 10 Hz (16th notes at 150 BPM), as patches have no tempo input yet.

```
cargo run -p kahuna-compiler -- build examples/event-horizon --output-dir /tmp/event-horizon
/tmp/event-horizon/bin/event-horizon
```

`examples/aurora-veil` is a pad: six voices with a five-voice unison stack of a saw, a square and two triangle layers
(a fifth and an octave above) plus a sine one octave below. Slow LFOs (0.25 and 0.125 Hz) and a four-second swell
envelope morph the layers into each other, with a two-second attack and a three-second release. The velocity of the
played note (`kahuna-std/to-velocity`, 0 to 1) scales the level, opens the filter and shifts the mix towards the upper
layers. The swell envelope and a slow LFO move the filter, and the pulse width of the square wave follows the 0.25 Hz LFO.

```
cargo run -p kahuna-compiler -- build examples/aurora-veil --output-dir /tmp/aurora-veil
/tmp/aurora-veil/bin/aurora-veil
```

To change a patch while it plays, start a copy of an instrument with `live --watch`, press Space for the demo notes,
and edit and save its `patch.json`:

```
cp -r examples/nebula-stack /tmp/nebula-live
cargo run -p kahuna-compiler -- live /tmp/nebula-live --watch
```

`cargo test` generates the crate of every instrument in `examples/`, so an example that no longer compiles fails the
tests.

The crate `kahuna-examples` embeds `examples/` as whole directories, so a tool (the Studio) ships the examples that match
the format it reads: `kahuna_examples::examples()` lists them with their metadata and `Example::write_to(dir)` writes one
to disk. It reads `examples/` through a relative path, so it works as a path or git dependency, not as a published crate.

`kahuna-compiler --help` lists the other commands: `watch` and `manifest`, which writes the manifest of a unit
library.

`cargo test` runs the fast tests. `cargo test -- --ignored` also builds the golden synth for real, twice (the second
build must reuse the build cache), and starts the executable: with audio it must run until Enter, without audio it
must exit with `Error: …` and status 1, never with a panic.

---

## Crates

| Crate                | Role                                                            |
|----------------------|-----------------------------------------------------------------|
| `kahuna-compiler`    | CLI and library: instrument compiler, language front end        |
| `kahuna-core`        | Unit and patch abstractions, stream and port types; units behind a common interface |
| `kahuna-unit`        | The `#[kahuna_*]` attribute macros                              |
| `kahuna-unit-syntax` | Parser for unit declarations, shared by macros and compiler     |
| `kahuna-patch`       | Instrument and patch format, unit catalog and patch analysis    |
| `kahuna-engine`      | Runs a patch without compiling it, with the same samples as the generated code, and changes it while it plays |
| `kahuna-live`        | The host of `kahuna-compiler live`                              |
| `kahuna-examples`    | The instruments of `examples/`, embedded, for tools such as the Studio |
| `kahuna-std`         | Standard unit library                                           |
| `kahuna-runtime`     | Starts and stops an instrument on audio (cpal) and MIDI (midir) devices |
| `kahuna-plugin`      | Runs a compiled instrument as a CLAP or VST3 plugin (nice-plug) |
| `golden_output`      | Hand-written instrument that the generated code is compared to  |

More background is in [docs/architecture.md](docs/architecture.md).

---

## License

[MIT](./license.md)