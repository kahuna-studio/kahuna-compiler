//! What the generated `main.rs` of an instrument does on the command line: asks which devices to use
//! and waits for the keys that play the demo notes or quit.

use crate::{audio, midi, selection, RunningInstrument, RuntimeConfig, RuntimeError};
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::terminal;
use std::io::{self, IsTerminal};

/// The devices the user picks. Without a terminal, or where there is nothing to choose between,
/// the system default is used.
pub(crate) fn choose_devices() -> Result<RuntimeConfig, RuntimeError> {
  if !io::stdin().is_terminal() {
    return Ok(RuntimeConfig::default());
  }
  Ok(RuntimeConfig { audio_output: choose_audio_output()?, midi_input: choose_midi_input() })
}

/// Keeps the instrument playing until the user quits. On a terminal, Space plays the demo notes and
/// Enter, Esc, `q` or Ctrl-C quit. Anywhere else, one line on stdin (or a closed stdin) quits.
pub(crate) fn run_until_quit(instrument: &RunningInstrument) {
  if io::stdin().is_terminal()
    && let Some(_raw_mode) = RawMode::enable()
  {
    eprint!("[Kahuna] Running. Press Space to play a few notes, Enter to quit.\r\n");
    listen_for_keys(instrument);
    return;
  }
  eprintln!("[Kahuna] Running. Press Enter to quit.");
  wait_for_enter();
}

fn choose_audio_output() -> Result<Option<String>, RuntimeError> {
  let names = audio::list_outputs()?;
  let default = audio::default_output_name().and_then(|name| names.iter().position(|n| *n == name)).unwrap_or(0);
  Ok(ask("Audio output", &names, default))
}

fn choose_midi_input() -> Option<String> {
  // Without a MIDI system `start` says so and runs silent, so a failing list is an empty one here.
  let names = midi::list_inputs().unwrap_or_default();
  ask("MIDI input", &names, 0)
}

/// The name of the chosen entry, or `None` for the default where there is nothing to choose between.
fn ask(title: &str, names: &[String], default: usize) -> Option<String> {
  if names.len() < 2 {
    return None;
  }
  let index = selection::choose(title, names, default, &mut io::stdin().lock(), &mut io::stderr()).ok()?;
  names.get(index).cloned()
}

fn listen_for_keys(instrument: &RunningInstrument) {
  loop {
    match event::read() {
      Ok(Event::Key(key)) if key.kind == KeyEventKind::Press => match key.code {
        KeyCode::Char(' ') => instrument.play_demo(),
        KeyCode::Enter | KeyCode::Esc | KeyCode::Char('q') => return,
        KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => return,
        _ => {}
      },
      Ok(_) => {}
      Err(_) => return,
    }
  }
}

fn wait_for_enter() {
  let mut line = String::new();
  io::stdin().read_line(&mut line).ok();
}

/// The terminal delivers single key presses while this exists and is back to normal when it is dropped.
struct RawMode;

impl RawMode {
  fn enable() -> Option<Self> {
    terminal::enable_raw_mode().ok().map(|_| Self)
  }
}

impl Drop for RawMode {
  fn drop(&mut self) {
    terminal::disable_raw_mode().ok();
  }
}
