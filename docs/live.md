# Changing a patch while it plays

```
kahuna-compiler live <instrument_dir>
kahuna-compiler live <instrument_dir> --watch
```

`live` generates a host for the instrument in `<instrument_dir>/.kahuna/live/`, builds it with cargo and runs it on
the default audio output and MIDI input, and on the default audio input and MIDI output once the patch uses them. The host contains every unit of the instrument's libraries and runs the patch
with the engine (`kahuna-engine`), so a changed patch needs no new build. The first build compiles all dependencies and
takes a few minutes, later starts take seconds.

The host plays `patch.json` as it is at the start. A patch with errors does not stop it: it is silent until it gets a
patch without errors.

Nodes that stay keep their instances: a held note goes on sounding and an envelope stays where it is. What counts as
the same node is described in [architecture.md](architecture.md#changing-the-patch-while-it-plays).

## Trying it out

With `--watch` the host applies `patch.json` whenever it is saved. Work on a copy, so that the example stays as it is:

```
cp -r examples/nebula-stack /tmp/nebula-live
cargo run -p kahuna-compiler -- live /tmp/nebula-live --watch
```

Press Space for a few demo notes, or play on a connected MIDI keyboard. Edit `/tmp/nebula-live/patch.json` in a text
editor and save: the change is audible at once. A rejected patch is reported with its error, and the last one keeps
playing. Enter quits.

## The message channel

Without `--watch` the host takes requests on stdin and answers on stdout, one JSON object per line. This is how the
Studio drives it, as a child process: `kahuna-compiler live` passes its stdin and stdout on to the host and writes
nothing to stdout itself. Cargo's output, warnings and what the runtime says about the devices go to stderr.

Requests:

| Request                              | Meaning                                                  | Reply                   |
|--------------------------------------|----------------------------------------------------------|-------------------------|
| `{"type":"patch","patch":{…}}`       | Play this patch, the complete contents of `patch.json`   | `applied` or `rejected` |
| `{"type":"demo"}`                    | Play the demo notes                                      | none                    |
| `{"type":"quit"}`                    | Stop; closing stdin does the same                        | none                    |

Replies:

| Reply                                  | Meaning                                                                        |
|----------------------------------------|--------------------------------------------------------------------------------|
| `{"type":"ready","sample_rate":48000}` | The instrument is playing. Always the first line                               |
| `{"type":"applied"}`                   | The patch plays from the next block on                                         |
| `{"type":"rejected","error":"…"}`      | Nothing changed. Also the reply to a line that cannot be read                  |

The second line, after `ready`, is the reply for the `patch.json` the host started with. Every `patch` request and
every unreadable line gets exactly one reply, in the order of the requests. The host does not write `patch.json`;
saving it is up to the sender.

`kahuna-compiler live` exits with status 1 and an `Error: …` on stderr if the host cannot be built or no audio output
can be opened.

## Limits

- Units are compiled into the host. A change of unit code, or of the libraries, needs a restart of `live`.
- There is no ramp between the old and the new patch, so a change can click.
- Only the first error of a patch is reported.
- The devices are the system defaults.
