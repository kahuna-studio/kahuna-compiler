# Kahuna — Architecture

## Overview

Kahuna Compiler compiles a patch — a graph of modules and converters — into a generated Rust crate, and that crate into a
standalone application or a CLAP and VST3 plugin. The goal is to run the crate directly inside Kahuna Studio as well.
Kahuna Studio, the graphical application, is developed in a separate repository.

Next to this pipeline, the repository contains the front end for Kahuna source code (grammar, parser, AST,
serializers; see [documentation](language/01-modules.md)). It is not connected to code generation yet:
units are Rust code, declared with attribute macros, and patches are JSON.

## Model

- **Module** — an audio-rate processing unit with one or more input and/or output ports (e.g., an oscillator, a
  low-pass filter, an ADSR envelope).
- **Converter** — a lightweight transform between two streams; one input, one output (e.g. transforming a MIDI
  event stream into a frequency signal).
- **Value operator** — arithmetic on single values with no sense of time, e.g. multiply, add, clamp, crossfade.
  Written as a plain function; the compiler calls it once per sample, so it works on audio signals and
  parameters alike, depending on what is connected.
- **Region** — a frame around part of a patch that runs once per lane, e.g. once per voice (`poly` and `unison` in `kahuna-std`).
  It has inputs from outside and outputs with one value per lane; the nodes inside run per lane. A library defines
  regions like modules.
- **Merge** — the one way out of a region: it combines the lanes into one.
- **Unit** — a module, a converter, a region, or a value operator. Used where something applies to all of them
  without distinguishing them.
- **Patch** — a graph that wires units together, using I/O nodes to connect to the outside world.
- **Parameter definition** — one value exposed for host automation: id, name, port, range. Hand-maintained in
  [`patch.json`](patch-format.md#parameters). The compiler can suggest a
  starting set from a patch's unconnected ports and the parameters a library manifest declares for a unit, but the
  authored section is the source of truth, not something continuously derived.
- **Library** (unit library) — a collection of units that is distributed and versioned together, e.g. `kahuna-std`,
  or a designer's private collection. Technically a Rust library crate, kept outside the instrument directory.
- **Library manifest** — `kahuna-library.json`, the description a library publishes of its units (id, ports), so a
  patch can reference them without inspecting their source.
- **Instrument** — a patch, together with the units it uses and the parameter definitions it exposes.

Cardinalities:

- An instrument has exactly one patch, which holds its parameter definitions.
- A patch wires together units (zero units would be possible but quite useless).
- Every unit belongs to exactly one library and has exactly one entry in that library's manifest.
- A library has exactly one manifest and one or more units.
- An instrument uses any number of libraries: `kahuna-std`, plus those listed in `instrument.toml`.

## Instrument structure

An instrument lives in a directory:

```
my-synth/                   instrument directory
  instrument.toml           metadata: name, creator, handle, version, kahuna, [libraries] (not supported yet)
  patch.json                patch graph
  .kahuna/                  generated, regenerated on every compile, not committed
    rust/                   the generated Rust project (Cargo.toml, src/, target/)
    bin/                    the compiled instrument: executable and plugins
```

There is no Rust in the instrument directory. Units come from libraries, which live anywhere on disk or in a
repository, and the Studio works the same way wherever they are.

`instrument.toml` is simple, flat, hand-written metadata:

| Key           | Required | Meaning                                                          |
|---------------|----------|------------------------------------------------------------------|
| `name`        | yes      | The name shown to people                                         |
| `creator`     | yes      | Handle of who made the instrument                                |
| `handle`      | yes      | Handle of the instrument: name of the generated crate and executable |
| `version`     | yes      | Semantic version                                                 |
| `kahuna`      | yes      | Semver requirement on the toolchain, e.g. `"0.1"`                |
| `[libraries]` | no       | Unit libraries besides `kahuna-std` (not supported yet)          |

A handle is kebab case: `[a-z][a-z0-9]*(-[a-z0-9]+)*`. `{creator}/{handle}` identifies an instrument, written like a
unit reference. Other keys are rejected. `kahuna_patch::instrument` reads and writes the file, for the compiler and for
other tools such as the Studio.

Three things have versions of their own: the toolchain (compiler, runtime and engine), the libraries and the instrument.
`kahuna` states which toolchain versions can build the instrument, written like the version of a Cargo dependency. The
compiler's version stands for the toolchain. `build` and `live` compare it before they look at the rest of the file, so
an instrument for a newer Kahuna is reported as such, even when it uses keys this one doesn't know. Reading the file
with `kahuna_patch::instrument` compares nothing: a tool can open instruments for every toolchain version.

`patch.json` is
structured and touched by tooling (the Studio writes patches; the compiler can seed parameter
suggestions). Its format is specified in [patch-format.md](patch-format.md); its JSON Schema is
generated from the types of the compiler.

A library is any Rust library crate that provides one or more units and a manifest — a private collection shared
across instruments, `kahuna-std`, or any other library. Every library except `kahuna-std` is listed in
`instrument.toml` under `[libraries]`, written like a Cargo dependency (version, `path`, or `git`). A patch can
reference units from any mix of these as `{library}/{unit id}`, e.g. `kahuna-std/adsr`.

Currently `[libraries]` is not supported yet: the compiler rejects it. Every instrument gets `kahuna-std` as an
implicit dependency, without listing it.

## Compiling an instrument

Kahuna's compiler is a CLI tool, installed separately from any one instrument. The crates of the toolchain, which every
generated crate depends on by path, belong to one compiler version. An installed compiler is laid out as

```
<toolchain>/bin/kahuna-compiler
<toolchain>/crates/kahuna-core, kahuna-runtime, kahuna-std, ...
```

and finds them relative to its own executable, so several versions can be installed next to each other. Without a
`crates/` directory there (a compiler built from a checkout), the crates next to its sources are used. The compiler
only reads them. Kahuna Studio's installer ships this layout.

Compiling an instrument looks like:

```
kahuna-compiler build my-synth/
```

1. The compiler reads `instrument.toml` and `patch.json`.
2. It empties `.kahuna/rust/`, except cargo's `target/` and `Cargo.lock`.
3. It locates every library (`kahuna-std` for now) via `cargo metadata`, and reads their manifests.
4. It validates the patch against the collected manifests and generates `patch.rs`.
5. It writes a crate named after the handle of the instrument to `.kahuna/rust/`: `Cargo.toml`, `src/lib.rs` (the patch as
   a module), `src/patch.rs` and `src/main.rs` (a standalone executable on the audio and MIDI devices its patch uses).
6. It runs `cargo build --release`. Cargo's output is shown while it runs, and what it has built is taken from its
   `compiler-artifact` messages.
7. It puts the results into `.kahuna/bin/`. A failed build leaves those of an earlier build in place.

`--target` says what to build and can be repeated: `standalone` (the default), `clap` and `vst3`. For a plugin target,
step 5 also writes the crate `{handle}-plugin` to `.kahuna/rust/plugin/`, a member of the same workspace, so that all
targets share `target/`. Its library is bundled as follows:

| | CLAP | VST3 |
|---|---|---|
| Linux | `{handle}.clap` | `{handle}.vst3/Contents/{arch}-linux/{handle}.so` |
| Windows | `{handle}.clap` | `{handle}.vst3/Contents/{arch}-win/{handle}.vst3` |
| macOS | `{handle}.clap/Contents/MacOS/{handle}` | `{handle}.vst3/Contents/MacOS/{handle}` |

On macOS both are bundles with `Info.plist` and `PkgInfo`, signed ad hoc.

`--output-dir` puts the generated files somewhere other than `.kahuna/`. An instrument that builds into the default
`.kahuna/` and has no `.gitignore` gets one that ignores `.kahuna/`; an existing `.gitignore` is never edited.

The end-to-end test (`kahuna-compiler/tests/end_to_end.rs`) covers this chain with the golden instrument. The fast
part compares the generated `patch.rs` with `tests/fixtures/instruments/golden-synth/expected-patch.rs`; a change to
the generator that is intended means copying the new `patch.rs` over that file. The ignored part builds the instrument
twice, checks that the second build reuses `.kahuna/rust/target`, and starts the executable (`cargo test -- --ignored`).

## Parameters at run time

The generated `patch.rs` has a `PARAMETERS` table with what is known about each parameter, and `Patch::new` returns the
patch together with its `PatchParameters`. These hold one atomic value per parameter, in the order of the table, so
another thread sets them while the patch plays on the audio thread, without a lock. `process` reads every parameter once
per block, so all lanes get the same value. A reset of the patch leaves them as they are. The types are in
`kahuna_core::parameters` and are the same for both backends.

An engine writes the values into wires before each block. A change of the patch brings a new set of values, in which
the [editor](#changing-the-patch-while-it-plays) keeps what was set for parameters that start where they did.

## Describing what a patch can be made of

`kahuna-compiler catalog` resolves the libraries of an instrument like `build` and prints their units, the
interfaces and the merge as JSON for editors, so they keep no list of ports of their own. Defaults and ranges
come from the library manifests, the port rules from `kahuna-patch`. See [catalog](catalog.md).

## Checking a patch

`kahuna-compiler analyze` takes a patch on stdin, resolves the libraries in a temporary project and prints the
`Diagnostics` of parsing and analysis. Editors get the rules of the compiler this way instead of having their
own. With `--ranges` the command also prints which values can arrive at each port, so an editor draws the sweep of a
modulated knob without repeating the rules. It is an option because the plain output is an array, which the Studio
reads. See [analyze](analyze.md).

## Playing an instrument while patching it

The Studio does not load an instrument into its own process. `kahuna-compiler live my-synth/` runs it in a process of
its own and takes changes of the patch over a message channel, on the devices named on its command line, see
[live.md](live.md):

1. The compiler reads `instrument.toml`, locates the libraries and reads their manifests, as `build` does.
2. It writes a crate `{instrument}-live` to `.kahuna/live/rust/`: `src/registry.rs` (the unit registry, see below),
   `src/catalog.json` (the unit catalog of the same units) and a `src/main.rs` that hands both to
   `kahuna_live::run_host`.
3. It builds the crate with cargo and runs the executable.

The host (`kahuna-live`) plays the patch with the engine and analyses every change itself, with the catalog it was
built with, so only the patch crosses the process boundary. It starts with an empty patch and applies `patch.json` to
it like any later change.

A process of its own keeps the units of an instrument's libraries, which are compiled per instrument, out of the
Studio's build, and a unit that crashes does not take the Studio with it. Lines of JSON on stdin and stdout need no
ports or permissions, and the host ends when the Studio does, because its stdin closes.

## Why

**The generated patch crate is named `{instrument}`, not `{instrument}-patch`.** It's the primary artifact; the
instrument's own name should be the plain one, with supporting crates suffixed off it — `{instrument}-plugin`
depends on `{instrument}`, not on an implementation detail of what it was generated from.

**`{instrument}` is generated into `.kahuna/rust/`, never next to hand-written code.** Nothing hand-written depends
on the generated patch — the dependency only goes the other way. That makes regeneration safe: the project can be
deleted and rewritten on every patch change without touching hand-written code, and there's nothing in it a
developer would want to edit. The directory has a fixed name rather than the instrument's, so nothing else in
`.kahuna/` can collide with an instrument called `bin`.

**Instruments contain no Rust.** Custom units are written in libraries, with whatever tools the developer already
uses for Rust, and an instrument refers to them under `[libraries]`. The trade-off: a repository that holds only the
instrument doesn't contain its custom units; a library is its own repository, or the instrument repository is split
into `instrument/` and `crates/`.

**Parameter definitions are hand-maintained, not derived.** The patch graph alone doesn't know about parameters
a library manifest declares for a unit independent of any port, so a purely derived list would always be incomplete. The
compiler can seed a starting set from the patch's unconnected ports and the manifests it collects, but
the section in `patch.json` is authored and validated, not generated fresh each time.

**Libraries publish a manifest instead of relying on the Cargo dependency alone.** Cargo already solves getting the
code. What it doesn't solve is letting the compiler know a unit's ports and name before generating code against
it — the manifest is what closes that gap, and what makes "import units from anywhere" actually work.

**Manifests are generated from source and committed to the library's own repo, not computed on demand.**
`kahuna-compiler manifest` reads the library's source with `syn` and writes `kahuna-library.json`; the
`#[kahuna_module]` macro and this generator share one parser (`kahuna-unit-syntax`), so they always agree on a
unit's id and ports. The alternative — discovering manifests by compiling and executing a library's code at
patch-compile time — was rejected to avoid running arbitrary code just to resolve a patch. The trade-off: a
manifest can fall out of sync with its library's code if the source changes without regenerating it. Kahuna
doesn't verify this itself; keeping manifests current is left to the library's own CI/CD pipeline.

**Optional parameters are declared in the type, not with a default.** A parameter input that has a sensible value
when left alone takes `#[input(default = ...)]`, and `process()` never sees an `Option`. A parameter whose absence
means something takes `Parameter<Option<T>>`: the manifest lists it with `required: false` and no `default`,
and `process()` receives `None` when nothing is connected. The `filter` unit uses this for its two cutoffs: only
`low_pass_cutoff` connected is a low pass, only `high_pass_cutoff` a high pass, both a band pass. The alternative, a mode
parameter, was rejected because wiring already says what the patch means. `Option` is accepted only on parameter
inputs: signals and events have no "not connected" value that `process()` could branch on per block.

**The range belongs to the port, and the type name is a shortcut for it.** `Unipolar`, `Bipolar` and `Frequency` are
aliases of `f32` whose names stand for a range; `range = ..` on a port declares another one, or one side of it.
`kahuna-unit-syntax` resolves this once, so manifests and the catalog carry the result. Distinct newtypes were
rejected: they would need converters between ports that only differ in the values they are meant for. A value written
by hand is checked against the range: a unit's `default` outside it is an error of the shared parser, a value in the
`defaults` of a patch only a warning, since it is not clamped and the patch still says what was meant. What arrives
over cables is derived by the analysis (`kahuna-patch/src/ranges.rs`) and is a warning too, for every
input with a range. A value that is unknown raises none, and neither does one that value operators calculate: the bounds
of `frequency * ratio` reach far beyond what a patch plays. See [patch format](patch-format.md#ranges).

**A value operator declares how its range follows from its inputs.** The analysis never runs the code of a unit, so it
cannot find the range of a function by calling it, and reading it from the body would only work for the simplest ones.
The rule in the attribute, e.g. `range = a + b`, is a small expression that manifests and the catalog carry and that
`kahuna-patch/src/operator_ranges.rs` evaluates with intervals. It works the same for the operators of any library.

**A port can carry any value type that may travel through a cable.** `Signal<T>`, `Parameter<T>` and `Event<T>` take
the `T` the unit's author writes: a number, a bool, an enum, a struct such as a stereo frame. The rule is `Copy +
Default + 'static` for signals and parameters, which are copied between buffers and start out as `T::default()`, and
`Clone + 'static` for events, which only exist when they happen and need no default (`MidiEvent` has none). All of them
are `Send`, as is the state of a unit, since a patch is handed to the audio thread. The unit
macros check every port against it, spanned at the port's type, so a violation is reported where the type is written.
Nothing converts implicitly: two ports connect when their types have the same name, with `Unipolar`, `Bipolar` and
`Frequency` counting as `f32`, and a value of another type needs a converter that outputs it. A library defines such a converter
the same way as any other unit.

The manifest only has a type as written in the unit, which may not be in scope in the generated crate, so the macros
define an alias per port, `{Unit}{Port}Value` (`NoiseColorValue` for the port `color` of `Noise`), next to the unit.
The generated patch names the buffer of a wire through the alias of the port that produces it. Types are compared by
name: two different types with the same name are not caught by the compiler but by rustc, when it builds the generated
crate. The interface nodes and the value operators stay at `MidiEvent` and `f32`.

**A merge combines signals and parameters of any type that implements `Mix`, and collects events.** `Mix` (in
`kahuna-core`) adds two values and scales one by a factor; zero is the type's `Default`. It is implemented for `f32` and,
element by element, for arrays of up to 32 values that are `Mix` themselves (the limit comes from `Default` for arrays),
so a stereo frame `[f32; 2]` merges like a mono sample. For a struct, `#[derive(Mix)]` from `kahuna-unit` combines the
fields one by one; the struct needs `Clone`, `Copy` and `Default` as well, and every field must be `Mix`. A `merge`
node has the kind and the type of what it merges, and its output is the same. The modes `sum` and `average` need
nothing else. A type without `Mix` is not caught by the compiler but by rustc, when it builds the generated crate. A
parameter has one value per lane, which the merge combines to one value. Events have no sum or average: the merge
collects the events of the first lane, then those of the second and so on, and only the mode `sum` is accepted for them.

**A region is a frame around nodes that run once per lane.** In `patch.json` a `region` node lists its `nodes`:
`{ "id": "poly_0", "kind": "region", "region": "kahuna-std/poly", "lanes": 8, "nodes": [ .. ] }`. `region` is the
unit of a region in a library, like `unit` of a module; `kahuna-std/poly` gives a MIDI instrument its voices with a
voice allocator. `lanes` says how many lanes there are. The region node has the ports of its unit (`poly`:
`midi_events` in, `out` once per lane). Every node
listed in `nodes` runs once per lane, whether or not it has an input that differs between lanes. What comes into
the region from outside, such as a cutoff from a knob, reaches every lane. The one way out is a `merge`, which is
listed in `nodes` as well: it combines the lanes, runs once, and its output can be used outside. The edges stay one
flat list, and node ids are unique across the whole patch. The compiler rejects a node outside a region that reads
the lanes of one without a merge, a merge outside a region or fed from elsewhere, a node that reads the lanes of
another region, and an interface node inside a region. Earlier the region was
derived from the nodes between a `poly` node and its `merge`; listing them makes the patch say what runs per lane,
and a patch with the old `poly` node is rejected with a message that names the new form.

**Regions nest.** A `region` node can be listed in the `nodes` of another region, e.g. a `unison` inside every voice
of a `poly`. The lanes of the inner region lie next to each other: with 4 voices of 3 unison lanes there are 12 lanes,
and lane `voice * 3 + unison` is the unison lane `unison` of voice `voice`. The inner region runs once per outer lane
(it has one instance per outer lane, so a `poly` inside a `poly` keeps its notes per outer lane), and it gets its part
of every lane output. A node inside the inner region reads the values of the outer region as they are: every inner
lane gets the value of its outer lane. The other way round it needs a `merge`, and each `merge` combines the lanes of
the region it is listed in: the merge inside the inner region leaves one value per outer lane, and a merge of the
outer region combines those. A node of the outer region that reads the inner lanes without a merge is rejected.

**A region is a unit of a library.** It is declared like a converter with `#[kahuna_region(id = "...")]`: `#[input]`
ports take what comes from outside, `#[output]` ports hold one value per lane. `init(env, lanes)` creates it, and
`process(inputs.., outputs..)` runs once per block, outside the lanes, taking the input values directly like a
converter does. An event output is `&mut [Vec<T>]`, a parameter output `&mut [T]` and a signal output
`&mut LaneWindow<T>`, each with one entry per lane. The window is the part of the `LaneBuffer` for the lanes of the
call: all lanes of a region outside of others, and the lanes belonging to the current outer lane for a region inside
another, numbered from 0 in both cases, so the region cannot tell where it is. The inputs have no `default` and are not `Option`, since a region
without its input has nothing to distribute. The core knows no kind of region: `poly` is in `kahuna-std` and does
what the voice allocator in the core did before, and `unison` gives each lane its place in a stack of identical
voices. A library can ship others. The manifest lists a region with the kind `region`, and the catalog resolves `region` of a
region node the way it resolves `unit` of a module; naming a unit of another kind there is an error, as is naming a
region as a module.

**Unison has no inputs.** `kahuna-std/unison` has the outputs `index` (0 to `count - 1`), `count` (the number of lanes,
the same on every lane) and `position` (spread evenly from -1 on the first lane to 1 on the last, 0 for a single
lane). The same sound runs on every lane because everything from outside reaches all lanes; what makes the lanes
differ is what the nodes inside do with the position, such as `scale-offset` for a detune amount in front of an
oscillator's frequency.

**A patch gives unconnected inputs their values.** The top level of `patch.json` can have a `defaults` section next
to `nodes` and `edges`: `"defaults": { "tremolo_lfo_0.frequency": 3.0, "amp_env_0.release": 1.5 }`. A key is a port
like in an edge (with an index for an input that takes several connections, and only then), a value a number or `true` or `false`. For an input without a connection the
generated code uses, in this order: the value in `defaults`, the default of the unit, and for a module the module's own
resolution (`None` for an optional input). A value stands in for the connection of a required input too, so an
oscillator needs no cable for a fixed frequency. A connection to the port wins; the value stays in the file and
applies again when the cable is removed. The `Parameter` inputs of all units and the inputs of value operators have
defaults, with the value type `f32` (a number) or `bool`; a signal input, an event input, any input of a merge or an
interface, a port or node that does not exist and a value of the wrong type are errors that name the key. A signal
input carries audio, where a constant would only be a DC offset. A number outside the `range`
of its port is a warning, not an error. The section has the shape that a preset of the same ports needs later, and the
values are what automation overrides at run time.

**An edge with `low` and `high` modulates a port.** `{ "from": "lfo_0.out", "to": "filter_0.low_pass_cutoff",
"low": -600, "high": 600 }` does not feed the port; it maps the range of the source onto `low` to `high` and adds the
result, in the unit of the port (Hz for a cutoff). The value the port has without it, from a cable or from `defaults`,
is where the sweep starts: the position of the knob, as in Vital or Massive, with `low` and `high` as the two ends of
the sweep around it. Two offsets say what a single factor could not without knowing the source: an LFO can move a value
one way only, and the numbers on a cable read in the unit of the port whatever the source's range is. Absolute targets
were rejected: the knob would lose its effect, and two modulations of one port could not be added. Any number of edges
can modulate one port, and they add up. The result is limited to the range of the port, since several modulations easily
sum beyond it. A source can be a signal or a parameter of type `f32` with a known range; the value of a signal is the
one at the start of the block, so the port is modulated at block rate (a block of 256 frames at 48 kHz is about 5 ms,
fast enough for LFOs and envelopes, not for audio-rate FM; the filter interpolates its coefficients across the block). The analysis derives the source's range and turns `low` and
`high` into an offset and a factor, which both backends apply. Only `f32` parameter inputs of modules can be modulated; a
value operator takes a signal as it is, so there is nothing to start from. `defaults` do not need a cable to be
modulated.

**An enum is the simplest custom type.** A plain enum marked `#[kahuna_enum]` is the value type of parameter ports,
e.g. `Parameter<Option<NoiseColor>>` on the `noise` unit. The macro adds `Debug`, `Clone`, `Copy`, `PartialEq`, `Eq`
and `Default`, which is the first variant, and implements `kahuna_core::KahunaEnum`, which names the variants and turns
an index into one; variants carry no data. The manifest lists each enum under `enums` with its name, its path in the
library and its variants as written, which the catalog of the analysis uses to check what `defaults` of a patch name.
Generated code writes a constant as the variant itself. A parameter is the index of a variant, which plugins offer to
their host as a stepped value shown by name, and which generated code and the engine turn back into the variant once per
block.

**Units are referenced by id, not by Rust path.** An id defaults to the struct name in kebab-case
(`AdsrEnvelope` → `adsr-envelope`) and can be pinned with `#[kahuna_module(id = "...")]`, so renaming or moving a
struct doesn't have to break existing patches. Ids are short names that match `[a-z][a-z0-9]*(-[a-z0-9]+)*`
(`to-freq`, `adsr`), because the Studio builds node ids from them (`to-freq_0`), and an id is unique within its library:
the compiler rejects a `kahuna-library.json` that uses one twice. Where two libraries of an instrument have a unit with
the same id, the catalog gives both a short name with the library and an underscore as prefix (`kahuna-std_sine`,
`my-effects_sine`); references in patches always carry the library, so they stay `kahuna-std/sine` and
`my-effects/sine`.

**The instrument directory is addressed by path, not by crate name.** The compiler always looks for `instrument.toml`
and `patch.json` at fixed relative locations, so renaming an instrument or a library crate
doesn't break anything.

**IO nodes are the one thing that varies between targets.** `{instrument}` never knows whether it's driven by a
DAW's buffer callback or by `cpal` directly — that's decided entirely in `{instrument}-plugin`.

## Patch analysis

`kahuna-patch` holds what does not depend on how a patch is run: the types of `instrument.toml` and `patch.json`, the interface of the unit
catalog, and `analyze`, which validates a patch against a catalog and returns its nodes in the order they run, each
with its unit, its lanes and resolved inputs, and the parameters with their ranges and start values, or all errors
of the patch as `Diagnostics`
([codes](patch-format.md#diagnostics)). Parsing a `PatchGraph` reports its errors the same way. Two backends read this result, the code generator of the compiler and
the engine (`kahuna-engine`), so both agree on which patches are valid and what they mean. The catalog is built from
the library manifests in the compiler; `pipeline::load_instrument` returns it with the patch of an instrument.

## Units at run time

The generated patch calls every unit with its own types. An engine, which runs a patch without compiling it, only
knows the units when it reads the patch, so it needs them behind one interface. `kahuna_core::dynamic` is that
interface.

- **Adapters.** The unit macros implement `DynamicUnit` for every module, converter and region: it takes the wires of
  a call and calls the typed `process` with them, so a unit is written once for both ways of running it. A value
  operator gets a function `{name}_kahuna_unit()` next to it, which works on a whole block, sample by sample. Operators
  that take a list of values, or have type parameters, get none, as patches can't use them yet.
- **Wires.** One buffer per output port, one entry per lane: a `LaneBuffer` for a signal, a `Vec` for a parameter, a
  `Vec` of event lists for events. An input names a wire and a lane. Defaults and modulated values are wires the host
  fills, so units don't know about them.
- **Merge.** The type of a wire knows how to merge lanes if the value type implements `Mix`; the macros find that out
  for each output port, so a library's own types merge like numbers.
- **Registry.** A `UnitRegistry` maps `{library}/{unit id}` to the unit's description: its ports, the types of its
  output wires and its constructor. The compiler generates its source from the unit catalog (`registry_generator`),
  to be compiled into a host together with the libraries.

A call does not allocate. The host checks the value types of all connections before it runs them; a wire of the wrong
type inside a call is a bug of the host and panics.

## Engine

`kahuna-engine` runs a patch without compiling it, and changes the patch while it plays. It is what the host of
`kahuna-compiler live` runs. The code generator stays the way to export an instrument.

`Engine::new(patch, registry, env, factory)` takes the analyzed patch and the registry of the units compiled into the
host. It goes through the nodes in the order they run and builds a schedule: one wire per output port, the unit
instances (one per lane, in the order generated code creates them) and one step per node. `Engine` implements `KahunaPatch`, so
`kahuna-runtime` can run it like a generated `Patch`. A block does not allocate on its own account; units allocate as
they do in generated code.

What generated code writes into a call, the engine prepares in wires. A default of the patch is a wire with one value.
A parameter is a wire with one value too. A modulated port is a wire with one value per lane, computed before every call. Merges use the function of the wire
type. Building the engine fails, with the node in the message, if a unit is not in the registry, if the registry and
the catalog disagree about the ports of a unit, if connected ports have different value types (compared as types, not
by name), or if a merge gets values that don't implement `Mix`.

**The engine plays the same samples as the generated code.** `kahuna-compiler/tests/engine.rs` compiles generated
patches into the test and compares both backends bit by bit: the golden instrument, and `engine-features`, a patch
with nested regions, all kinds of merges, defaults, modulation and noise. Its `expected-patch.rs` is kept like the one
of the golden instrument. Noise units take their seeds from a counter of the process, so the test renders each backend
in a process of its own.

### Changing the patch while it plays

`Engine::editable(patch, registry, env, factory)` returns the engine for the audio thread and an `Editor` for a
control thread. `Editor::update(patch)` builds the schedule of the new patch and sends it to the engine, which takes
it over before its next block and sends the replaced one back.

- **Instances stay.** A node is the same as before if it has the same id and unit and is in the same regions with the
  same numbers of lanes (for a region, its own as well). It keeps its instances, and the values of its output wires,
  since a unit need not write an output that did not change; no state is copied. Interfaces are kept by their id too.
  Every other node gets new instances, so changing the lane count of a region starts the voices inside it anew.
  Anything else (connections, defaults, `low` and `high`, merge modes, the order of the nodes) changes without new instances.
- **The audio thread neither allocates nor frees.** The new schedule has empty places for what stays, and the engine
  swaps those in from the old one. Removed instances go back to the editor inside the replaced schedule and are
  dropped by its next `update` or `free_retired`. Both queues hold `MAX_PENDING_UPDATES` schedules; while the engine
  does not process, further updates fail. Only if the editor is dropped with changes still waiting does the engine
  free the schedules it replaces.
- **An error changes nothing.** If the schedule cannot be built, the engine goes on with the one it has.
- A removed audio output gets one empty block, so its device does not go on playing the last one. A removed MIDI
  output ends the notes that still sound.

There is no ramp between the old and the new schedule, so a change of what reaches the audio output can click.

## Runtime

`kahuna-runtime` runs a compiled `Patch` on the audio and MIDI devices of the system. It has two layers, so
that a host other than the generated `main.rs` can use it later:

- `start(config, max_buffer_size, build_patch)` opens the devices, builds the patch with the device's sample
  rate and starts playing. It returns a `RunningInstrument`; dropping it stops audio and MIDI. `build_patch` gets
  the factory of the IO nodes, which the live host clones to create nodes for later changes. `RuntimeConfig`
  selects the audio output and input by exact device name, `None` is the system default, and the MIDI input and
  output as a `MidiPort`: the first port, the port with a name, or none. `list_audio_outputs()`, `list_audio_inputs()`, `list_midi_inputs()` and
  `list_midi_outputs()` return the names to choose from.
  `RunningInstrument::io_meter()` gives the peak levels and the MIDI activity at the devices since the previous
  reading, which the live host sends over its [message channel](live.md#the-message-channel).
- `run_standalone(max_buffer_size, build_patch)` is what the generated `main.rs` calls. On a terminal it lists the
  audio outputs and MIDI inputs and asks for a number for each (Enter takes the default: the system's default audio
  output and the first MIDI port; a list with fewer than two entries is not asked). Without a terminal it uses the
  default devices. It then calls `start` and waits for the keys: on a terminal Space calls
  `RunningInstrument::play_demo()` (an arpeggio and a chord, sent through the MIDI queue like a keyboard) and
  Enter, Esc, `q` or Ctrl-C quit; without a terminal, or if the terminal cannot be switched to raw mode, one line on
  stdin (or a closed stdin) quits. An audio input and a MIDI output are asked for only if the patch has `audio_in`
  or `midi_out`, when the patch is built.
  The keys are read through `crossterm`, on Windows directly from the console through `windows-sys`: `crossterm`
  depends on `winapi`, which needs import libraries that the `windows-gnullvm` toolchain of an installed Studio
  does not bring along. Dependencies of the runtime must link with that toolchain alone.

`run_until_quit(instrument, poll)` is the waiting part of `run_standalone` for another host: it reacts to the same
keys and calls `poll` about ten times a second, which `live --watch` uses to look at `patch.json`.

All failures are a `RuntimeError` with a message for the user (`No audio output device found`,
`Audio output device 'X' not found. Available: A, B`, a sample format other than f32, errors of cpal and midir). The
generated `main.rs` prints `Error: {error}` to stderr and exits with status 1. A missing MIDI device is not an error:
the instrument starts and says on stderr that it is silent until a device is connected and the instrument is
restarted. A MIDI port that was asked for by name and cannot be used is an error.

The audio callback runs the patch in chunks of at most `max_buffer_size` frames, whatever size the device delivers,
so a patch never gets more frames than it was built for. The buffer size of the stream is `max_buffer_size` where
the device supports it, otherwise the device's own. The channel count comes from the device: mono gets the mix of
left and right, more than two channels get left and right on the first two and silence on the rest. Startup is
described on stderr (`[Audio] Device`, `Sample rate`, `Channels`, `Buffer size`, `[MIDI] Connected to`); while
running, only audio stream errors are printed. MIDI note on, note on with velocity 0 (as note off) and note off are
understood, on any channel.

The audio input is opened when the first `audio_in` node is created, so an instrument without one never touches a
microphone. It runs at the sample rate of the output and needs an f32 format at that rate. A mono device feeds both
channels, of more than two channels the first two are taken. The patch gets silence until a whole block has arrived;
at most two blocks are held, older frames are dropped. The two devices have their own clocks, which is not
compensated: they can drift apart into an occasional gap or dropped block. Use headphones, or a microphone next to
the speakers feeds back.

`midi_out` sends note on and note off on the first channel, without timing inside a block. Notes that still sound
when the node goes away are ended. A MIDI port that leads back to the instrument's own input (`midi_in` wired to
`midi_out` on a loopback port such as ALSA's `Midi Through`) repeats every note forever.

A missing audio input or MIDI output is reported on stderr and the node does nothing; a device asked for by name in
`RuntimeConfig` that does not exist is an error.

Known limitation: the audio callback and the patch's I/O nodes share the output and input buffers through a mutex.

## Plugins

A plugin is a `cdylib` crate `{instrument}-plugin` next to the patch crate. It implements
`kahuna_plugin::Instrument` for the patch (name, creator, id, version, which interfaces and parameters it has) and calls
`export_plugin!`, which makes the library both a CLAP and a VST3 plugin. The compiler generates this crate (see
[Compiling an instrument](#compiling-an-instrument)); `golden_output/plugin` is the hand-written version it is
compared to.

`kahuna-plugin` is to a host what `kahuna-runtime` is to the audio and MIDI devices: it provides the IO nodes and
calls `process`. `nice-plug` stays behind it, neither units nor patches see it.

- **Notes start on their frame.** A patch reads its events once per call, so the block of the host is split at
  every event. Values that are read once per call, such as modulation, are therefore read more often while notes
  arrive. The standalone runtime does not split, there an event waits for the next block.
- **The patch is built when the host activates the plugin**, with its sample rate. Blocks longer than 2048 frames
  are split.
- **The plugin id is `kahuna.{creator}.{handle}`**, and the VST3 class id is a hash of it. Saved projects refer to the
  plugin by these, so renaming an instrument makes it a different plugin for a host.
- **Ports.** The output is always stereo, a stereo input exists only for a patch with `audio_in`, and notes go in
  and out only for `midi_in` and `midi_out`. A patch with `audio_in` and without `midi_in` is announced as an effect.
- **A reset of the host ends all notes** and brings every unit back to the state it was created in. The generated
  `Patch` does this by running `init` of each unit again, or `reset(&mut self, env)` (for a region
  `reset(&mut self, env, lanes)`) where a unit has that method.
- **The audio thread does not allocate.** Event buffers have room for 1024 events from the start. A unit must not
  allocate in `process`, and one whose `init` allocates needs a `reset` that clears what it has in place.
- **Parameters** are the [parameters of the patch](#parameters-at-run-time), under their ids and in their order. The
  host saves and restores their values. An automation change applies to a whole block of the host, not from its frame
  on.
- There is no UI, hosts show their generic one. Of MIDI only notes arrive, on any channel.

`scripts/validate-plugins.sh` builds the examples and a test instrument with parameters as plugins and runs `clap-validator` and `pluginval` on them, a
second time with `kahuna-plugin/assert_process_allocs`, which ends the process when the audio thread allocates. CI
runs it on Linux.

## Crates reference

| Crate                 | Role                                                                  |
|------------------------|-----------------------------------------------------------------------|
| `kahuna-core`         | Module, port, and patch abstractions; units behind a common interface |
| `kahuna-unit`         | `#[kahuna_module]`, `#[kahuna_converter]`, `#[kahuna_region]`, `#[kahuna_value_operator]` macros |
| `kahuna-unit-syntax`  | Parser for unit declarations, shared by the macro and the compiler    |
| `kahuna-patch`        | Patch format, unit catalog and patch analysis, shared by backends     |
| `kahuna-engine`       | Runs a patch without compiling it                                     |
| `kahuna-live`         | The host of `kahuna-compiler live`: message channel and file watching |
| `kahuna-examples`     | The instruments of `examples/`, embedded as whole directories; the Studio depends on it |
| `kahuna-std`          | Ready-made units, importable like any other library                   |
| `kahuna-compiler`     | CLI and library: instrument compiler, front end for Kahuna source              |
| `kahuna-plugin`       | Bridges `{instrument}` to `nice-plug` (plugin target)                 |
| `kahuna-runtime`      | Starts and stops an instrument on audio and MIDI devices (standalone target) |
| `{instrument}`        | Generated: the compiled patch                                         |
| `{instrument}-live`   | Generated: the host that plays the instrument while it is patched     |
| `{instrument}-plugin` | Generated: the plugin library around `{instrument}`                   |