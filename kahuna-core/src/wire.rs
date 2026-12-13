//! What a value type needs to travel through a patch cable.
//!
//! The macros of `kahuna-unit` check every port against these functions, so a type that does not
//! qualify is reported at the port that uses it.
//!
//! Signals and parameters are copied between buffers and start out as `T::default()`. Events only
//! exist when they happen, so they need `Clone` and no default. All are `Send`, since a patch is
//! handed to the audio thread.

pub const fn signal_value<T: Copy + Default + Send + 'static>() {}

pub const fn parameter_value<T: Copy + Default + Send + 'static>() {}

pub const fn event_value<T: Clone + Send + 'static>() {}
