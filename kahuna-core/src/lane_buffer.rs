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
}
