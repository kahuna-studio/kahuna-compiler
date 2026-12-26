# Checking a patch

```
kahuna-compiler analyze [--ranges] <instrument_dir> < patch.json
```

Checks a patch against the units of the instrument without generating code, and prints its errors and warnings as
JSON on stdout. The patch comes from stdin, so an editor can check what it has not saved yet.

The command reads `instrument.toml` and checks its `kahuna` entry, as `build` does. It does not read
`patch.json` and writes nothing into the instrument directory; the project it locates the libraries with is
a temporary one.

## Output

An array, empty if there is nothing to report:

```json
[
  {
    "severity": "error",
    "code": "missing_connection",
    "message": "required input 'sine_0.frequency' needs exactly one connection, found 0, or a value in the defaults of the patch",
    "node": "sine_0",
    "port": "frequency"
  },
  {
    "severity": "warning",
    "code": "default_out_of_range",
    "message": "default 'adsr_0.sustain' is 1.5, outside the range 0..=1 of the port",
    "node": "adsr_0",
    "port": "sustain"
  }
]
```

`severity` is `error` or `warning`; a patch without errors is valid, whatever its warnings. `node`, `port` and `edge`
(`{ "from": "…", "to": "…" }`) are present where the diagnostic has such a place. The codes,
and which errors are reported together, are described in [patch format](patch-format.md#diagnostics).

## Ranges

With `--ranges` the command prints an object: `diagnostics` is the array above, `ranges` says which values can
arrive at the ports.

```json
{
  "diagnostics": [],
  "ranges": {
    "inputs": {
      "square_0.pulse_width": [0.2, 0.8],
      "vca_0.in[1]": [0.0, 1.0]
    },
    "outputs": {
      "stack_0.count": [1.0, null]
    }
  }
}
```

`inputs` and `outputs` list ports as `node.port`, and `node.port[index]` for one connection of an input that takes
several. A range is `[low, high]` with `null` for an open side. A port whose values are unknown is missing, and a
patch with errors has no ranges. [Patch format](patch-format.md#derived-ranges) says how they are derived. The range
of a modulated input is the sweep of its knob.

The exit status is 0 whenever the patch was checked, whatever was found. It is 1, with `Error: …` on stderr
and nothing on stdout, if it could not be checked: `instrument.toml` is missing, invalid or for another version
of Kahuna, or the libraries cannot be located.
