# The format of `patch.json`

`patch.json` is the patch of an instrument: the units it uses, the cables between them, the values of the ports
that have no cable and the values a host can automate. The IDE writes it, the compiler reads it. This page is the
specification; the semantics of regions, merges and the value types are explained in [architecture.md](architecture.md).

`patch.json` has no format version of its own: it is in the format of the Kahuna toolchain that the `kahuna` entry of
the `instrument.toml` next to it names, and it is only read together with that file.

Two things define the format together:

- **The JSON Schema** [`schemas/patch.schema.json`](../schemas/patch.schema.json) (draft 2020-12) describes the
  structure: which fields exist, which are required, their types and the patterns of port references. It is
  generated from the types of the compiler, so it cannot differ from what the compiler reads. `kahuna-compiler schema`
  prints it, and `UPDATE_SCHEMA=1 cargo test -p kahuna-compiler --test patch_schema` rewrites the file; the test fails
  when the file is out of date. A patch can name it with `"$schema": "../../schemas/patch.schema.json"` for validation
  and completion in editors.
- **The rules below** are what a schema cannot say, because they depend on other parts of the patch or on the units of
  a library. The compiler checks them when it analyses the patch, and each violation is an error that names the node
  or port.

Fields the format does not know are ignored by the compiler and accepted by the schema, so a tool may keep its own
data (such as node positions) in the file.

## Structure

```json
{
  "nodes": [ .. ],
  "edges": [ { "from": "freq_0.out", "to": "sine_0.frequency" } ],
  "defaults": { "adsr_0.release": 1.5 },
  "parameters": [ { "id": "release", "name": "Release", "port": "adsr_0.release", "range": [0, 5] } ]
}
```

| Field        | Required | Meaning                                                                                       |
|--------------|----------|-----------------------------------------------------------------------------------------------|
| `nodes`      | yes      | The nodes outside of all regions. A region lists the nodes inside of it.                      |
| `edges`      | no       | The cables, one flat list for the whole patch. Nodes inside of regions are named by their id. |
| `defaults`   | no       | The values of input ports without a connection, by port.                                      |
| `parameters` | no       | The ports a host can automate, in the order it lists them.                                    |

### Nodes

Every node has an `id` and a `kind`; the other fields depend on the kind.

| `kind`      | Fields                                                                           | Meaning                                                                                               |
|-------------|----------------------------------------------------------------------------------|-------------------------------------------------------------------------------------------------------|
| `interface` | `interface`: `midi_in`, `midi_out`, `audio_in` or `audio_out`                    | The way into or out of the instrument. Not allowed inside a region.                                   |
| `module`    | `unit`: `library/name`                                                           | A unit with state that processes signals, like `kahuna-std/adsr`.                                     |
| `converter` | `unit`                                                                           | Turns one kind of stream into another, like `kahuna-std/to-freq`. One input, one output.              |
| `operator`  | `unit`                                                                           | A value operator without state, like `kahuna-std/multiply`.                                           |
| `region`    | `region`: `library/name`, `lanes`: integer of at least 1, `nodes`: list of nodes | A frame around nodes that run once per lane. Regions can be nested.                                   |
| `merge`     | `mode`: `average` or `sum`                                                       | Combines the lanes of the region it is listed in. The only way out of a region. Only inside a region. |

The `kind` of a node has to match the kind of its unit in the library: a `module` cannot name a converter.

### Interface ports

| `interface` | Ports                                                                         | Stream               |
|-------------|-------------------------------------------------------------------------------|----------------------|
| `midi_in`   | output `midi_events`                                                          | events (`MidiEvent`) |
| `midi_out`  | input `midi_events`, required                                                 | events (`MidiEvent`) |
| `audio_in`  | outputs `left` and `right`                                                    | signal (`f32`)       |
| `audio_out` | inputs `left` and `right`, both required; connect one output to both for mono | signal (`f32`)       |

Events of a region reach `midi_out` through a merge with the mode `sum`.

### Port references

A port is written `node.port`, like `adsr_0.release`. An input that takes several connections is addressed with the
index of the connection, `mult_0.in[1]`. The node is named by its `id`; the pattern is
`^[A-Za-z_][A-Za-z0-9_-]*\.[A-Za-z_][A-Za-z0-9_]*(\[[0-9]+\])?$`. The ports of a region are its inputs and its
outputs, which hold one value per lane.

### Edges

`{ "from": "<output port>", "to": "<input port>" }` feeds the input with the output. An output port is never indexed.

`"low": <number>` and `"high": <number>` make the edge a modulation; it needs both. It does not feed the port. The
range of the source is mapped onto `low` to `high`, and the result is added to the value of the port, in the unit of the
port: `low` is what the smallest value of the source adds, `high` what its largest one adds.

| Source                       | `low`, `high` | Adds to a cutoff                        |
|------------------------------|---------------|-----------------------------------------|
| envelope, 0 to 1             | `0`, `3000`   | 0 Hz at rest, up to 3000 Hz             |
| LFO, -1 to 1                 | `-200`, `200` | 200 Hz down and up                      |
| LFO, -1 to 1                 | `0`, `400`    | 0 to 400 Hz, one way only               |
| envelope, 0 to 1             | `0`, `-500`   | nothing at rest, down to -500 Hz        |

The value to start from is the cable of the port, else its value in `defaults`. Any number of edges can modulate a port,
and what they add is summed. The result is limited to the [range](#ranges) of the port. A source can be a signal or a
parameter of type `f32`; the value of a signal is the one at the start of the block. It needs a
[derived range](#derived-ranges) with both ends, since `low` and `high` stand for them. The mapping follows the range,
not the values that happen to be played: a source of 0 to 20000 that stays near 440 moves little between `low` and
`high`. A [parameter](#parameters) gives its port its whole range, not only the value it starts at, so `low` and `high`
also stay the ends of what a source adds when a knob upstream of it is turned. Only `f32` parameter inputs of modules
can be modulated.

### Defaults

`"defaults": { "<port>": <number, boolean or string> }` gives an input without a connection a value. It replaces the default
of the unit, and it stands in for the cable of a required input. A connection to the port wins over the value, which
stays in the file. A number is for ports of type `f32`, `true` or `false` for `bool`, and the name of a variant for a
port of an enum type, like `"noise_0.color": "Pink"` (the [catalog](catalog.md) lists them). Every parameter input of a unit
(module, converter or region) and every input of a value operator can have one; event and signal inputs, merges and
interfaces cannot. An input that takes several connections has a value per index, like `"mult_0.in[1]": 0.5`, which is
an operand like a cable: the indices of both together count from 0 without gaps. A number outside the [range](#ranges) of
its port is a [warning](#diagnostics), also while a connection wins over it: the patch compiles and plays with the value
as written.

### Parameters

Each entry of `parameters` makes the value of one port settable while the instrument plays. A parameter takes the place
of the port's value in `defaults`: it is the value the port has without modulation, and modulations are added to it.
Built instruments and [`live`](live.md) read it at the start of every block. Plugins offer the parameters to their host
for automation, and the host saves their values with its project.

| Field   | Required | Meaning                                                                                            |
|---------|----------|----------------------------------------------------------------------------------------------------|
| `id`    | yes      | What saved host projects refer to the parameter by, like `filter_cutoff`: `^[a-z][a-z0-9_]*$`.     |
| `name`  | yes      | What the host shows.                                                                               |
| `port`  | yes      | The port, `node.port` or `node.port[index]`: one that can have a value in [`defaults`](#defaults). |
| `range` | no       | `[low, high]` of a number. Required if the [range](#ranges) of the port does not have both ends.   |
| `unit`  | no       | What a number is measured in, e.g. `Hz`.                                                           |
| `skew`  | no       | Above 0, by default 1. At `position` (0 to 1) of the knob the value is `low + (high - low) * position^(1 / skew)`; below 1 gives the low end more of the knob. |

A parameter is a number on an `f32` port, a switch on a `bool` port and a choice among the variants on a port of an
enum type; a switch and a choice have no `range`, `unit` or `skew`. Hosts save a choice as the position of the variant,
so reordering the variants of an enum changes what saved projects choose. A parameter
starts at the value of the port in `defaults`, else at the default of the unit, so a port without either needs one in
`defaults`. A number has to start within its range.

Renaming a node, or anything else about the patch, does not change an `id`: a host project that was saved with the
instrument finds its values by it.

A parameter of a port that a cable feeds has no effect, and a `range` may go beyond that of the port. Both are
[warnings](#diagnostics).

### Ranges

A patch has no ranges of its own for its ports; they come from the units. A port has the range its unit declares with
`#[input(range = ..)]` or `#[output(range = ..)]`, else the range its value type stands for:

| Type in the unit's source              | Range        |
|----------------------------------------|--------------|
| `Unipolar`, and so `Control`           | 0 to 1       |
| `Bipolar`, and so `Audio`              | -1 to 1      |
| `Frequency`, in Hz                     | 0 to 20000   |
| anything else, e.g. `f32`              | none         |

Only the name as written counts: a library's own `type Cutoff = f32` stands for no range, so its ports declare one.
A `default` in a unit's source must lie within the range of its port, the bounds included: otherwise the unit does not
compile, and `kahuna-compiler manifest` rejects the library.

The signals of `audio_in` and `audio_out` have the range -1 to 1.

Ranges don't decide what connects, and nothing on a cable is clamped or rescaled: a sum of audio signals can exceed 1.
The one exception is a [modulated](#edges) input, whose value is limited to the range of its port.

The output of a value operator has no declared range. The operator states how it follows from the ranges of its inputs,
in the `range` argument of its attribute, e.g. `#[kahuna_value_operator(range = input * scale + offset)]`:

| In the rule                              | Stands for                                                        |
|------------------------------------------|-------------------------------------------------------------------|
| the name of a numeric input              | the values of the input, of all its cables if it takes several    |
| a number, or `-1.0..=1.0`, `0.0..`       | exactly these values                                              |
| `a + b`, `a - b`, `a * b`, `-a`          | all results of the calculation on the values of both sides        |
| `min(a, b)`, `max(a, b)`                 | all results of the minimum or maximum                             |
| `hull(a, b, ..)`                         | everything any of them covers, as for a crossfade                 |

In a folded operator the names are those of its two parameters, and the rule is applied from cable to cable like the
function. A fixed range is for a function that the other forms cannot describe. Nothing checks that the rule matches the
function.

### Derived ranges

From the ranges of the units, the analysis derives which values can arrive at each port of a patch:

| Port                                                | Values                                                                |
|-----------------------------------------------------|-----------------------------------------------------------------------|
| Output of a module, converter, region or `audio_in` | the range of the port                                                 |
| Output of a value operator                          | its rule, applied to the values of its inputs                         |
| Output of a merge with `average`                    | those of its input                                                    |
| Output of a merge with `sum`                        | those of its input times the lanes of its region                      |
| Input with a cable                                  | those of the source                                                   |
| Input without a cable, exposed as a parameter       | the `range` of the parameter; unknown for a switch                    |
| Input without a cable                               | the one value in `defaults`, else the default of the unit             |
| Modulated input                                     | the start value plus `low` to `high` of every modulation, limited     |

An open side stays open, and a negative factor swaps the sides. The values of a port are unknown if its unit declares no
range for it, or an operator no rule, and so is everything derived from them, such as a merge of unknown values. An
operator can still give known values from an unknown input: what `clamp` gives lies between its bounds. A modulated input
with an unknown start value is bounded by the range of its port.

An input that is fed beyond its range is a [warning](#diagnostics). Unknown values are not, and neither is what value
operators calculate, directly or through a merge: the bounds of their results are the extremes of all combinations,
which e.g. a pitch ratio times a frequency never gets near. A modulated input cannot leave its range.

## Rules the compiler checks

| Rule                                                                                                                                                                                                                                                      | Error contains                                                                                            |
|-----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|-----------------------------------------------------------------------------------------------------------|
| Node ids are unique across the patch, including those inside of regions.                                                                                                                                                                                  | `duplicate node id`                                                                                       |
| A node id starts with a letter or `_` and has letters, digits, `_` and `-`; two ids must not become the same identifier once `-` is `_`.                                                                                                                  | `is not valid`, `would both become`                                                                       |
| Every edge and every default names an existing node and an existing port.                                                                                                                                                                                 | `unknown node`, `does not exist`, `has no input port`                                                     |
| The units exist in the libraries of the instrument and have the kind of the node.                                                                                                                                                                         | `uses unknown unit`, `has the wrong kind for unit`                                                        |
| The edges form no cycle.                                                                                                                                                                                                                                  | `contains a cycle`                                                                                        |
| A source fits the port: the same kind of stream (events, signal or parameter; a value operator takes signals and parameters) and the same value type (`Unipolar`, `Bipolar` and `Frequency` are `f32`).                                                                | `type mismatch`                                                                                           |
| A required input has exactly one connection or a default. An optional input has at most one connection. An input that takes several connections has at least its minimum of cables and defaults, indexed from 0 without gaps.  | `needs exactly one connection`, `accepts at most one`, `needs at least`, `must be contiguous`             |
| A default or a modulation only goes to a port that can take it: `f32`, `bool` and enum parameter and operator inputs, not a signal, an event or the input of a merge or an interface. A modulated port needs a start value. A modulation needs `low`, `high` and a source with a range. | `default for`, `must be one of`, `cannot be modulated`, `no value to start from`, `needs a number as`, `range is unknown` |
| An interface is not inside a region. `lanes` is at least 1. A merge is inside a region and is fed by the lanes of that region.                                                                                                                            | `cannot be inside region`, `at least one lane`, `is outside of any region`, `needs input from the region` |
| A node reads what is outside of all regions and the lanes of the regions it is in. What other lanes have produced reaches it only through a merge.                                                                                                        | `reads the lanes of region`, `route it through a merge`                                                   |
| Events only merge with the mode `sum`.                                                                                                                                                                                                                    | `cannot be averaged`                                                                                      |
| A parameter has a valid `id` and a `name`; ids, and the hashes a host knows them by, are unique.                                                                                                                                                          | `duplicate parameter id`, `is not valid`, `needs a name`, `the same hash`                                 |
| A parameter exposes a port that can have a default, and no port has two.                                                                                                                                                                                  | `cannot expose`, `both expose`, `does not exist`, `has no input port`                                     |
| A parameter has a value to start from. A number has a `range` from a smaller to a larger number, a `skew` above 0 and starts within the range; a switch and a choice have neither, nor a `unit`.                                                                        | `has no default`, `needs a`, `outside its range`, `is a switch`, `is a choice`                                           |

## Diagnostics

A patch is checked in two steps, and each reports all errors it finds: first every node, edge, default and parameter
that cannot be read, then, if all can be read, the rules above. What only follows from another error is not reported: if a
unit is unknown, for instance, the nodes that read from it are not told that their input is missing.

[`kahuna-compiler analyze`](analyze.md) prints them as JSON. Each diagnostic has a `severity`, a `code`, a `message`, and where it applies the
`node`, the `port` of that node and the `edge` (`from` and `to`):

A diagnostic with the severity `error` keeps the patch from being compiled or played. One with the severity `warning`
points at something questionable: `build` and `live` print it to stderr and go on.

| Codes                                                                    | About                                         |
|--------------------------------------------------------------------------|-----------------------------------------------|
| `invalid_json`, `invalid_patch`                                          | The file as a whole                           |
| `invalid_node`, `invalid_edge`, `invalid_default`                        | One entry that cannot be read or used         |
| `invalid_parameter`, `duplicate_parameter_id`                            | Parameters                                    |
| `duplicate_node_id`, `invalid_node_id`                                   | Node ids                                      |
| `unknown_node`, `unknown_port`, `unknown_unit`, `wrong_unit_kind`        | References                                    |
| `invalid_lanes`, `invalid_placement`, `unreadable_lanes`, `averaged_events` | Regions and merges                         |
| `cycle`                                                                  | Nodes that feed each other                    |
| `type_mismatch`, `missing_connection`, `too_many_connections`, `invalid_index`, `invalid_modulation` | Connections     |
| `default_out_of_range` (warning)                                         | A value in `defaults` outside its range       |
| `range_exceeded` (warning)                                               | A cable beyond an input’s range               |
| `parameter_without_effect` (warning)                                     | A parameter of a port a cable feeds           |
| `parameter_out_of_range` (warning)                                       | A parameter beyond the range of its port      |

## Changing the format

A change to the structure is a change to the types in `kahuna-patch/src/patch_graph.rs`; regenerate the schema and commit it with the
change. A change to a rule belongs into this page. The old `poly` node, which a region replaced, is rejected with a
message that names the new form, so a patch in an outdated format fails loudly and does not run differently.
