/// How many events the buffer of an event output holds before it has to grow, which allocates.
pub const EVENT_CAPACITY: usize = 1024;

pub trait KahunaPatch {
  fn process(&mut self, frames: usize);

  /// Ends every note and clears what the units keep from earlier blocks. A host calls this on the audio
  /// thread, so it does not allocate.
  fn reset(&mut self) {}
}
