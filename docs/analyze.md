# Checking a patch

```
kahuna-compiler analyze <instrument_dir> < patch.json
```

Checks a patch against the units of the instrument without generating code, and prints what is wrong with it as
JSON on stdout. The patch comes from stdin, so an editor can check what it has not saved yet.

The command reads `instrument.toml` and checks its `kahuna` entry, as `build` does. It does not read
`patch.json` and writes nothing into the instrument directory; the project it locates the libraries with is
a temporary one.

## Output

An array, empty for a valid patch:

```json
[
  {
    "code": "missing_connection",
    "message": "required input 'sine_0.frequency' needs exactly one connection, found 0, or a value in the defaults of the patch",
    "node": "sine_0",
    "port": "frequency"
  }
]
```

`node`, `port` and `edge` (`{ "from": "…", "to": "…" }`) are present where the error has such a place. The codes,
and which errors are reported together, are described in [patch format](patch-format.md#diagnostics).

The exit status is 0 whenever the patch was checked, with or without errors. It is 1, with `Error: …` on stderr
and nothing on stdout, if it could not be checked: `instrument.toml` is missing, invalid or for another version
of Kahuna, or the libraries cannot be located.
