# Changing a patch while it plays

```
kahuna-compiler live <instrument_dir>
kahuna-compiler live <instrument_dir> --watch
```

`live` generates a host for the instrument in `<instrument_dir>/.kahuna/live/`, builds it with cargo and runs it on
an audio output and a MIDI input, and on an audio input and a MIDI output once the patch uses them (see
[Devices](#devices)). The host contains every unit of the instrument's libraries and runs the patch
with the engine (`kahuna-engine`), so a changed patch needs no new build. The first build compiles all dependencies and
takes a few minutes, later starts take seconds.

The host plays `patch.json` as it is at the start. A patch with errors does not stop it: it is silent until it gets a
patch without errors.

Nodes that stay keep their instances: a held note goes on sounding and an envelope stays where it is. What counts as
the same node is described in [architecture.md](architecture.md#changing-the-patch-while-it-plays).

## Devices

Without options the host uses the system's default audio devices and the first MIDI ports.

| Option                   | Effect                                            |
|--------------------------|---------------------------------------------------|
| `--audio-output <name>`  | Play on this audio output device                  |
| `--audio-input <name>`   | Capture from this audio input device              |
| `--midi-input <name>`    | Receive from this MIDI input port                 |
| `--midi-output <name>`   | Send to this MIDI output port                     |
| `--no-midi-input`        | Receive no MIDI                                   |
| `--no-midi-output`       | Send no MIDI                                      |

A name has to match exactly, as `kahuna-runtime` lists the devices (`list_audio_outputs` and its siblings). A named
device that does not exist ends `live` with an error, also if the patch does not use it. The devices stay as they are
until `live` is restarted.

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
nothing to stdout itself. Cargo's output, warnings (those about an applied
patch included) and what the runtime says about the devices go to stderr.

Requests:

| Request                              | Meaning                                                  | Reply                   |
|--------------------------------------|----------------------------------------------------------|-------------------------|
| `{"type":"patch","patch":{…}}`       | Play this patch, the complete contents of `patch.json`   | `applied` or `rejected` |
| `{"type":"parameter","id":"cutoff","value":1200}` | Set a [parameter](patch-format.md#parameters) of the patch that plays, a number, `true` or `false`, or `{"choice":1}` for the variant at that position | none |
| `{"type":"demo"}`                    | Play the demo notes                                      | none                    |
| `{"type":"quit"}`                    | Stop; closing stdin does the same                        | none                    |

Replies:

| Reply                                  | Meaning                                                                        |
|----------------------------------------|--------------------------------------------------------------------------------|
| `{"type":"ready","sample_rate":48000}` | The instrument is playing. Always the first line                               |
| `{"type":"applied"}`                   | The patch plays from the next block on                                         |
| `{"type":"rejected","error":"…"}`      | Nothing changed. `error` has one line per error of the patch. Also the reply to a line that cannot be read |
| `{"type":"io","audio_in":0.0,"audio_out":0.42,"midi_in":true,"midi_out":false}` | What passed the devices since the previous `io` reply, see below |

The second line, after `ready`, is the reply for the `patch.json` the host started with. Every `patch` request and
every unreadable line gets exactly one reply, in the order of the requests. The host does not write `patch.json`;
saving it is up to the sender.

A number is limited to the range of its parameter, and it counts from the next block on. A parameter keeps the value
that was set when the patch changes, as long as the patch starts it at the same value; a new start value replaces it.
An unknown id or a value of the wrong kind changes nothing and is reported on stderr.

`io` replies are not asked for and can come anywhere after the second line. While something happens, one is sent every
50 ms, and one more when it gets silent. `audio_in` and `audio_out` are the peak levels at the devices, 1.0 is full
scale and higher values clip. `midi_in` and `midi_out` say whether a note event was received or sent; demo notes do not
count as received. The audio input and the MIDI output report only while the patch uses them.

`kahuna-compiler live` exits with status 1 and an `Error: …` on stderr if the host cannot be built, no audio output
can be opened or a named device does not exist.

## Limits

- Units are compiled into the host. A change of unit code, or of the libraries, needs a restart of `live`.
- There is no ramp between the old and the new patch, so a change can click.
