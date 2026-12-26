use kahuna_core::{Bipolar, ModuleEnv};
use kahuna_unit::kahuna_region;

/// Stacks the same sound on every lane and tells each lane where it sits in the stack. The index runs from
/// 0 to `count - 1`, the position spreads the lanes evenly from -1 (first lane) to 1 (last lane), and a
/// single lane sits in the middle at 0. Detune, pan or phase offsets come from scaling the position
/// inside the region, e.g. with `scale-offset`.
#[kahuna_region(id = "unison")]
pub struct Unison {
    #[output(range = 0.0..)]
    index: Parameter<f32>,

    #[output(range = 1.0..)]
    count: Parameter<f32>,

    #[output]
    position: Parameter<Bipolar>,
}

impl Unison {
    pub fn init(_module_env: &ModuleEnv, _lanes: usize) -> Self {
        Self {}
    }

    pub fn process(&mut self, index: &mut [f32], count: &mut [f32], position: &mut [f32]) {
        let lanes = index.len();
        for lane in 0..lanes {
            index[lane] = lane as f32;
            count[lane] = lanes as f32;
            position[lane] = position_of(lane, lanes);
        }
    }
}

fn position_of(lane: usize, lanes: usize) -> f32 {
    if lanes < 2 {
        return 0.0;
    }
    2.0 * lane as f32 / (lanes - 1) as f32 - 1.0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(lanes: usize) -> (Vec<f32>, Vec<f32>, Vec<f32>) {
        let env = ModuleEnv { sample_rate: 48_000, max_buffer_size: 64 };
        let mut unison = Unison::init(&env, lanes);
        let (mut index, mut count, mut position) = (vec![0.0; lanes], vec![0.0; lanes], vec![0.0; lanes]);
        unison.process(&mut index, &mut count, &mut position);
        (index, count, position)
    }

    #[test]
    fn every_lane_gets_its_index_and_the_same_count() {
        let (index, count, _) = run(4);

        assert_eq!(index, [0.0, 1.0, 2.0, 3.0]);
        assert_eq!(count, [4.0; 4]);
    }

    #[test]
    fn the_positions_spread_evenly_from_minus_one_to_one() {
        let (_, _, position) = run(3);

        assert_eq!(position, [-1.0, 0.0, 1.0]);
    }

    #[test]
    fn a_single_lane_sits_in_the_middle() {
        let (_, _, position) = run(1);

        assert_eq!(position, [0.0]);
    }
}
