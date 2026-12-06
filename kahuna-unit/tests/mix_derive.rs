use kahuna_core::Mix;
use kahuna_unit::Mix;

#[derive(Clone, Copy, Default, PartialEq, Debug, Mix)]
struct Stereo {
    left: f32,
    right: f32,
}

#[derive(Clone, Copy, Default, PartialEq, Debug, Mix)]
struct Pair(f32, f32);

#[derive(Clone, Copy, Default, PartialEq, Debug, Mix)]
struct Voice {
    stereo: Stereo,
    harmonics: [f32; 2],
    level: f32,
}

#[derive(Clone, Copy, Default, PartialEq, Debug, Mix)]
struct Silence;

fn sum_of<T: Mix>(values: &[T]) -> T {
    values.iter().fold(T::default(), |sum, value| Mix::add(sum, *value))
}

#[test]
fn the_fields_of_a_struct_are_added_one_by_one() {
    let sum = sum_of(&[Stereo { left: 0.25, right: 1.0 }, Stereo { left: 0.5, right: -1.0 }]);

    assert_eq!(sum, Stereo { left: 0.75, right: 0.0 });
}

#[test]
fn the_fields_of_a_struct_are_scaled_one_by_one() {
    assert_eq!(Stereo { left: 1.0, right: -2.0 }.scale(0.5), Stereo { left: 0.5, right: -1.0 });
}

#[test]
fn a_tuple_struct_is_combined_by_position() {
    assert_eq!(Pair(1.0, 2.0).add(Pair(0.5, 0.5)), Pair(1.5, 2.5));
    assert_eq!(Pair(1.0, 2.0).scale(2.0), Pair(2.0, 4.0));
}

#[test]
fn fields_that_are_structs_or_arrays_are_combined_with_their_own_mix() {
    let voice = Voice { stereo: Stereo { left: 1.0, right: 2.0 }, harmonics: [0.5, 1.0], level: 4.0 };

    let average = Mix::scale(Mix::add(voice, voice), 0.5);

    assert_eq!(average, voice);
}

#[test]
fn a_struct_without_fields_stays_the_same() {
    assert_eq!(Silence.add(Silence).scale(3.0), Silence);
}
