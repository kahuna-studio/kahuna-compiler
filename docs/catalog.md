# The unit catalog

```
kahuna-compiler catalog <instrument_dir>
```

Prints what a patch of the instrument can be made of, as JSON on stdout: the units of its libraries
(`kahuna-std` for now), the interfaces and the merge. Editors draw and connect nodes with it.

The command reads `instrument.toml` and checks its `kahuna` entry, as `build` does. It does not read
`patch.json`. It locates the libraries through a project in `<instrument_dir>/.kahuna/catalog`
(`--output-dir` chooses another place) and compiles nothing. Errors go to stderr with exit status 1.

## Output

```json
{
  "units": [
    {
      "unit": "kahuna-std/adsr",
      "kind": "module",
      "short_name": "adsr",
      "inputs": [
        { "name": "attack", "kind": "parameter", "value_type": "f32", "arity": "optional", "default": 0.01, "range": [0.0, null] }
      ],
      "outputs": [{ "name": "envelope", "kind": "signal", "value_type": "f32", "range": [0.0, 1.0] }]
    }
  ],
  "interfaces": [
    {
      "interface": "midi_in",
      "inputs": [],
      "outputs": [{ "name": "midi_events", "kind": "event", "value_type": "MidiEvent" }]
    }
  ],
  "merge": {
    "modes": ["average", "sum"],
    "inputs": [{ "name": "in", "arity": "required" }],
    "outputs": [{ "name": "out" }]
  },
  "unsupported_units": [{ "unit": "kahuna-std/select", "reason": "..." }]
}
```

The example is shortened: `units` and `interfaces` list every entry with all its ports.

### Units

| Field        | Meaning                                                                                  |
|--------------|------------------------------------------------------------------------------------------|
| `unit`       | What the patch writes as `unit`, or as `region` for a region                              |
| `kind`       | The `kind` of the node: `module`, `converter`, `operator` or `region`                    |
| `short_name` | What node ids are built from, e.g. `adsr` for `adsr_0`                                   |

The inputs of a region are those of its opener, e.g. `midi_events` of `kahuna-std/poly`; `unison` has none.

`unsupported_units` lists the units of the libraries that patches can't use yet.

### Ports

| Field             | Meaning                                                                             |
|-------------------|-------------------------------------------------------------------------------------|
| `name`            | The port in a reference like `adsr_0.attack`                                        |
| `kind`            | `event`, `signal`, `parameter`, or `number`, which takes a signal or a parameter     |
| `value_type`      | Two ports fit when their names are equal; `Unipolar`, `Bipolar` and `Frequency` appear as `f32` |
| `options`         | Ports of an enum type: the names of its variants, in the order of the source         |
| `arity`           | Inputs only: `required`, `optional` or `variadic`                                   |
| `min_connections` | Variadic inputs only                                                                |
| `default`         | Inputs that declare one: the value without connection and without patch value       |
| `range`           | `[low, high]` of numeric ports, see [ranges](#ranges)                               |

### Ranges

`range` says which values a port is meant for. `null` is an open side, e.g. `[0.0, null]` for a time. A numeric port
without `range` takes or gives any value. The catalog has the resolved range, so editors don't derive one from a type:
it is what the unit declares, else what the value type in the unit's source stands for, see
[patch format](patch-format.md#ranges). The signals of the audio interfaces are `[-1.0, 1.0]`.

A `required` input of kind `parameter` or `number` can take its value from the `defaults` of the patch
instead of a connection, see [patch format](patch-format.md).

The ports of a merge have neither `kind` nor `value_type`: both are those of what is connected to `in`.
