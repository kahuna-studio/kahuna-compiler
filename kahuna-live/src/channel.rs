//! The message channel between a live host and whoever edits the patch: one JSON object per line.
//!
//! Requests arrive on the host's stdin, replies leave on its stdout; `docs/live.md` describes them. Every
//! `patch` request and every line that cannot be read gets exactly one reply, in the order of the requests,
//! `parameter`, `demo` and `quit` get none. `io` replies come in between, unasked.

use std::io::{self, BufRead, Write};

use eyre::{Result, WrapErr};
use kahuna_core::parameters::ParameterValue;
use kahuna_patch::patch_graph::PatchGraph;
use kahuna_runtime::IoActivity;
use serde::{Deserialize, Serialize};

/// A request as it is written on the channel.
#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Request {
    /// The complete patch, as in `patch.json`.
    Patch { patch: serde_json::Value },
    Parameter { id: String, value: ParameterValue },
    Demo,
    Quit,
}

/// A request that asks the host to do something.
#[derive(Debug)]
pub enum Command {
    Patch(PatchGraph),
    Parameter { id: String, value: ParameterValue },
    Demo,
}

#[derive(Debug, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Reply {
    /// The instrument is playing. Sent once, before anything else.
    Ready { sample_rate: u32 },
    /// The patch plays from the next block on.
    Applied,
    /// Nothing changed, the instrument goes on as before.
    Rejected { error: String },
    /// What passed the devices since the previous `io` reply.
    Io { audio_in: f32, audio_out: f32, midi_in: bool, midi_out: bool },
}

impl From<IoActivity> for Reply {
    fn from(activity: IoActivity) -> Self {
        let IoActivity { audio_in, audio_out, midi_in, midi_out } = activity;
        Reply::Io { audio_in, audio_out, midi_in, midi_out }
    }
}

impl Reply {
    pub fn of(result: Result<()>) -> Self {
        match result {
            Ok(()) => Reply::Applied,
            Err(error) => Reply::Rejected { error: format!("{error:#}") },
        }
    }
}

/// Handles requests until `quit` or the end of `input`. `execute` returns the result of commands that are
/// answered.
pub fn serve(
    input: impl BufRead,
    mut output: impl Write,
    mut execute: impl FnMut(Command) -> Option<Result<()>>,
) -> io::Result<()> {
    for line in input.lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let reply = match parse_request(&line) {
            Ok(Request::Quit) => break,
            Ok(Request::Demo) => execute(Command::Demo).map(Reply::of),
            Ok(Request::Parameter { id, value }) => execute(Command::Parameter { id, value }).map(Reply::of),
            Ok(Request::Patch { patch }) => match parse_patch(&patch) {
                Ok(patch) => execute(Command::Patch(patch)).map(Reply::of),
                Err(error) => Some(Reply::of(Err(error))),
            },
            Err(error) => Some(Reply::of(Err(error))),
        };
        if let Some(reply) = reply {
            send(&mut output, &reply)?;
        }
    }
    Ok(())
}

pub fn send(output: &mut impl Write, reply: &Reply) -> io::Result<()> {
    // In one write, so that replies of different threads do not mix on a shared stdout.
    let mut line = serde_json::to_string(reply)?;
    line.push('\n');
    output.write_all(line.as_bytes())?;
    output.flush()
}

fn parse_request(line: &str) -> Result<Request> {
    serde_json::from_str(line).wrap_err("Cannot read the message")
}

/// Parsed from text, as a patch file is, so that errors name the node they are about.
fn parse_patch(patch: &serde_json::Value) -> Result<PatchGraph> {
    patch.to_string().parse().wrap_err("Cannot parse the patch")
}

#[cfg(test)]
mod tests {
    use super::*;

    const PATCH: &str = r#"{"type":"patch","patch":{"nodes":[{"id":"midi_in_0","kind":"interface","interface":"midi_in"}]}}"#;

    /// The replies to `input` and the names of the commands that were executed.
    fn converse(input: &str) -> (Vec<serde_json::Value>, Vec<&'static str>) {
        let mut output = Vec::new();
        let mut executed = Vec::new();

        serve(input.as_bytes(), &mut output, |command| match command {
            Command::Patch(_) => {
                executed.push("patch");
                Some(Ok(()))
            }
            Command::Parameter { .. } => {
                executed.push("parameter");
                None
            }
            Command::Demo => {
                executed.push("demo");
                None
            }
        })
        .unwrap();

        let replies = String::from_utf8(output).unwrap().lines().map(|line| serde_json::from_str(line).unwrap()).collect();
        (replies, executed)
    }

    #[test]
    fn a_patch_is_executed_and_answered_with_one_line() {
        let (replies, executed) = converse(PATCH);

        assert_eq!(executed, ["patch"]);
        assert_eq!(replies, [serde_json::json!({"type": "applied"})]);
    }

    #[test]
    fn demo_is_executed_without_a_reply() {
        let (replies, executed) = converse("{\"type\":\"demo\"}\n\n");

        assert_eq!(executed, ["demo"]);
        assert!(replies.is_empty());
    }

    #[test]
    fn a_parameter_takes_a_number_or_a_switch_and_has_no_reply() {
        let input = "{\"type\":\"parameter\",\"id\":\"cutoff\",\"value\":1200}\n{\"type\":\"parameter\",\"id\":\"sync\",\"value\":true}";

        let (replies, executed) = converse(input);

        assert_eq!(executed, ["parameter", "parameter"]);
        assert!(replies.is_empty());
    }

    #[test]
    fn nothing_is_read_after_quit() {
        let (_, executed) = converse(&format!("{{\"type\":\"quit\"}}\n{PATCH}\n"));

        assert!(executed.is_empty());
    }

    #[test]
    fn a_line_that_is_no_request_is_rejected_and_the_next_one_is_read() {
        let (replies, executed) = converse(&format!("not json\n{{\"type\":\"dance\"}}\n{PATCH}\n"));

        assert_eq!(executed, ["patch"]);
        assert_eq!(replies.iter().map(|reply| reply["type"].as_str().unwrap()).collect::<Vec<_>>(), ["rejected", "rejected", "applied"]);
    }

    #[test]
    fn a_patch_that_cannot_be_parsed_is_rejected_with_the_node_it_is_about() {
        let (replies, executed) = converse(r#"{"type":"patch","patch":{"nodes":[{"id":"merge_0","kind":"blend"}]}}"#);

        assert!(executed.is_empty());
        assert!(replies[0]["error"].as_str().unwrap().contains("merge_0"), "{replies:?}");
    }

    #[test]
    fn device_activity_is_sent_as_one_line() {
        let mut output = Vec::new();
        let activity = IoActivity { audio_in: 0.0, audio_out: 0.5, midi_in: true, midi_out: false };

        send(&mut output, &Reply::from(activity)).unwrap();

        assert_eq!(output, b"{\"type\":\"io\",\"audio_in\":0.0,\"audio_out\":0.5,\"midi_in\":true,\"midi_out\":false}\n");
    }

    #[test]
    fn a_failed_command_is_answered_with_its_error() {
        assert_eq!(Reply::of(Err(eyre::eyre!("no such unit"))), Reply::Rejected { error: "no such unit".to_string() });
    }
}
