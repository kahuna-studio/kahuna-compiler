use super::Key;
use std::io;
use std::time::Duration;
use windows_sys::Win32::Foundation::{HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows_sys::Win32::System::Console::{
  CONSOLE_MODE, ENABLE_ECHO_INPUT, ENABLE_LINE_INPUT, ENABLE_PROCESSED_INPUT, GetConsoleMode, GetStdHandle, INPUT_RECORD, KEY_EVENT,
  KEY_EVENT_RECORD, ReadConsoleInputW, STD_INPUT_HANDLE, SetConsoleMode,
};
use windows_sys::Win32::System::Threading::WaitForSingleObject;

/// Virtual key codes of the Windows console.
const VK_RETURN: u16 = 0x0D;
const VK_ESCAPE: u16 = 0x1B;
/// What Ctrl-C arrives as while the console does not process it itself.
const CTRL_C: u16 = 3;

/// The console delivers single key presses while this exists and is back to normal when it is dropped.
pub(crate) struct RawTerminal {
  input: HANDLE,
  previous_mode: CONSOLE_MODE,
}

impl RawTerminal {
  /// `None` if standard input is not a console that can be switched.
  pub(crate) fn enable() -> Option<Self> {
    // SAFETY: asking for a standard handle has no preconditions, an invalid one makes the calls below fail.
    let input = unsafe { GetStdHandle(STD_INPUT_HANDLE) };
    let mut previous_mode = 0;
    // SAFETY: `previous_mode` outlives the call that writes it.
    if unsafe { GetConsoleMode(input, &mut previous_mode) } == 0 {
      return None;
    }
    let raw_mode = previous_mode & !(ENABLE_ECHO_INPUT | ENABLE_LINE_INPUT | ENABLE_PROCESSED_INPUT);
    // SAFETY: the handle is the one whose mode was just read.
    (unsafe { SetConsoleMode(input, raw_mode) } != 0).then_some(Self { input, previous_mode })
  }

  /// Waits at most `timeout`. `None` if no key with a meaning was pressed.
  pub(crate) fn next_key(&self, timeout: Duration) -> io::Result<Option<Key>> {
    let milliseconds = u32::try_from(timeout.as_millis()).unwrap_or(u32::MAX);
    // SAFETY: the handle stays open as long as the process.
    match unsafe { WaitForSingleObject(self.input, milliseconds) } {
      WAIT_OBJECT_0 => self.read_key(),
      WAIT_TIMEOUT => Ok(None),
      _ => Err(io::Error::last_os_error()),
    }
  }

  /// Takes one record from the input queue, which must not be empty: mouse, focus and size events count too.
  fn read_key(&self) -> io::Result<Option<Key>> {
    let mut record = INPUT_RECORD::default();
    let mut count = 0;
    // SAFETY: there is room for the one record that is asked for.
    if unsafe { ReadConsoleInputW(self.input, &mut record, 1, &mut count) } == 0 {
      return Err(io::Error::last_os_error());
    }
    if count == 0 || u32::from(record.EventType) != KEY_EVENT {
      return Ok(None);
    }
    // SAFETY: the event type says which field of the union is set.
    Ok(key_of(unsafe { record.Event.KeyEvent }))
  }
}

impl Drop for RawTerminal {
  fn drop(&mut self) {
    // SAFETY: restores the mode that was read from the same handle.
    unsafe { SetConsoleMode(self.input, self.previous_mode) };
  }
}

fn key_of(event: KEY_EVENT_RECORD) -> Option<Key> {
  if event.bKeyDown == 0 {
    return None;
  }
  // SAFETY: both fields of the union are plain integers, `ReadConsoleInputW` sets the wide character.
  let character = unsafe { event.uChar.UnicodeChar };
  match (event.wVirtualKeyCode, character) {
    (VK_RETURN | VK_ESCAPE, _) | (_, CTRL_C) => Some(Key::Quit),
    (_, character) if character == u16::from(b'q') => Some(Key::Quit),
    (_, character) if character == u16::from(b' ') => Some(Key::PlayDemo),
    _ => None,
  }
}
