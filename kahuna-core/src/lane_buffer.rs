/// One buffer of `len_per_lane` values for each lane of a region, e.g. the audio of every voice.
pub struct LaneBuffer<T> {
  data: Vec<T>,
  len_per_lane: usize,
}

impl<T: Default + Clone> LaneBuffer<T> {
  pub fn new(lanes: usize, len_per_lane: usize) -> Self {
    Self {
      data: vec![T::default(); lanes * len_per_lane],
      len_per_lane,
    }
  }
}

impl<T> LaneBuffer<T> {
  /// The part of the buffer for `lanes` lanes from `first_lane` on. A region gets its outputs this way, so
  /// a region inside another one sees only the lanes that belong to the lane of the outer region it runs for.
  #[inline]
  pub fn window_mut(&mut self, first_lane: usize, lanes: usize) -> LaneWindow<'_, T> {
    let start = first_lane * self.len_per_lane;
    let end = start + lanes * self.len_per_lane;

    LaneWindow { data: &mut self.data[start..end], len_per_lane: self.len_per_lane }
  }

  #[inline]
  pub fn lane(&self, lane: usize) -> &[T] {
    let start = lane * self.len_per_lane;
    let end = start + self.len_per_lane;

    &self.data[start..end]
  }

  #[inline]
  pub fn lane_mut(&mut self, lane: usize) -> &mut [T] {
    let start = lane * self.len_per_lane;
    let end = start + self.len_per_lane;

    &mut self.data[start..end]
  }
}

/// A part of a `LaneBuffer` with its own numbering of lanes, starting at 0.
pub struct LaneWindow<'a, T> {
  data: &'a mut [T],
  len_per_lane: usize,
}

impl<T> LaneWindow<'_, T> {
  #[inline]
  pub fn lanes(&self) -> usize {
    self.data.len().checked_div(self.len_per_lane).unwrap_or(0)
  }

  #[inline]
  pub fn lane(&self, lane: usize) -> &[T] {
    let start = lane * self.len_per_lane;

    &self.data[start..start + self.len_per_lane]
  }

  #[inline]
  pub fn lane_mut(&mut self, lane: usize) -> &mut [T] {
    let start = lane * self.len_per_lane;

    &mut self.data[start..start + self.len_per_lane]
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn every_lane_has_its_own_values() {
    let mut buffer = LaneBuffer::<f32>::new(2, 3);

    buffer.lane_mut(1).fill(0.5);

    assert_eq!(buffer.lane(0), [0.0; 3]);
    assert_eq!(buffer.lane(1), [0.5; 3]);
  }

  #[test]
  fn a_window_numbers_its_lanes_from_zero_and_writes_into_the_buffer() {
    let mut buffer = LaneBuffer::<f32>::new(6, 2);

    let mut window = buffer.window_mut(3, 2);
    assert_eq!(window.lanes(), 2);
    window.lane_mut(0).fill(1.0);
    window.lane_mut(1).fill(2.0);

    assert_eq!(buffer.lane(2), [0.0; 2]);
    assert_eq!(buffer.lane(3), [1.0; 2]);
    assert_eq!(buffer.lane(4), [2.0; 2]);
    assert_eq!(buffer.lane(5), [0.0; 2]);
  }
}
