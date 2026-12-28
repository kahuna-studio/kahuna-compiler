use super::Key;
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use crossterm::terminal;
use std::io;
use std::time::Duration;

/// The terminal delivers single key presses while this exists and is back to normal when it is dropped.
pub(crate) struct RawTerminal;

impl RawTerminal {
  /// `None` if the terminal cannot be switched.
  pub(crate) fn enable() -> Option<Self> {
    terminal::enable_raw_mode().ok().map(|_| Self)
  }

  /// Waits at most `timeout`. `None` if no key with a meaning was pressed.
  pub(crate) fn next_key(&self, timeout: Duration) -> io::Result<Option<Key>> {
    if !event::poll(timeout)? {
      return Ok(None);
    }
    Ok(match event::read()? {
      Event::Key(event) if event.kind == KeyEventKind::Press => key_of(event),
      _ => None,
    })
  }
}

impl Drop for RawTerminal {
  fn drop(&mut self) {
    terminal::disable_raw_mode().ok();
  }
}

fn key_of(event: KeyEvent) -> Option<Key> {
  match event.code {
    KeyCode::Char(' ') => Some(Key::PlayDemo),
    KeyCode::Enter | KeyCode::Esc | KeyCode::Char('q') => Some(Key::Quit),
    KeyCode::Char('c') if event.modifiers.contains(KeyModifiers::CONTROL) => Some(Key::Quit),
    _ => None,
  }
}
