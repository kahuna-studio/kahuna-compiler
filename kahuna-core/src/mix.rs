//! Combining the values of several voices into one, as a `merge` node of a patch does.

/// A signal value that voices can be added up and scaled by. Zero is `Default::default()`.
///
/// Implemented for `f32` and, element by element, for arrays of up to 32 values that are `Mix` themselves
/// (the limit comes from `Default` for arrays), so a stereo frame `[f32; 2]` can be merged.
pub trait Mix: Copy + Default + 'static {
    fn add(self, other: Self) -> Self;

    fn scale(self, factor: f32) -> Self;
}

impl Mix for f32 {
    #[inline]
    fn add(self, other: Self) -> Self {
        self + other
    }

    #[inline]
    fn scale(self, factor: f32) -> Self {
        self * factor
    }
}

impl<T: Mix, const N: usize> Mix for [T; N]
where
    [T; N]: Default,
{
    #[inline]
    fn add(self, other: Self) -> Self {
        std::array::from_fn(|index| self[index].add(other[index]))
    }

    #[inline]
    fn scale(self, factor: f32) -> Self {
        std::array::from_fn(|index| self[index].scale(factor))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_add_and_scale() {
        assert_eq!(Mix::add(0.25_f32, 0.5), 0.75);
        assert_eq!(Mix::scale(0.5_f32, 0.5), 0.25);
    }

    #[test]
    fn arrays_add_and_scale_element_by_element() {
        assert_eq!(Mix::add([0.25_f32, 1.0], [0.5, -1.0]), [0.75, 0.0]);
        assert_eq!(Mix::scale([0.5_f32, 1.0], 0.5), [0.25, 0.5]);
    }

    #[test]
    fn arrays_of_arrays_work_too() {
        let frame = [[1.0_f32, 2.0], [3.0, 4.0]];

        assert_eq!(Mix::add(frame, frame), [[2.0, 4.0], [6.0, 8.0]]);
    }

    #[test]
    fn zero_is_the_default() {
        assert_eq!(Mix::add(<[f32; 2]>::default(), [0.5, 0.25]), [0.5, 0.25]);
    }
}
