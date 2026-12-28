//! Single key presses from the terminal, without waiting for Enter. What a key means is the same everywhere,
//! how it is read is up to the platform.

#[cfg_attr(windows, path = "terminal/windows.rs")]
#[cfg_attr(not(windows), path = "terminal/crossterm.rs")]
mod platform;

pub(crate) use platform::RawTerminal;

/// What a key press asks a standalone instrument to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Key {
  /// Space.
  PlayDemo,
  /// Enter, Esc, `q` or Ctrl-C.
  Quit,
}
