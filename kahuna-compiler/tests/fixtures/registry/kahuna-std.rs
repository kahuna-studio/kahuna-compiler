/// Every unit of the libraries compiled into this host.
pub fn unit_registry() -> kahuna_core::dynamic::UnitRegistry {
    kahuna_core::dynamic::UnitRegistry::new([
        ("kahuna-std/add", kahuna_std::value_operators::arithmetic::add_kahuna_unit()),
        (
            "kahuna-std/adsr",
            <kahuna_std::modules::adsr_envelope::AdsrEnvelope as kahuna_core::dynamic::DescribedUnit>::description(),
        ),
        (
            "kahuna-std/band-pass",
            <kahuna_std::modules::band_pass::BandPass as kahuna_core::dynamic::DescribedUnit>::description(),
        ),
        (
            "kahuna-std/clamp",
            kahuna_std::value_operators::comparison::clamp_kahuna_unit(),
        ),
        (
            "kahuna-std/crossfade",
            kahuna_std::value_operators::mixing::crossfade_kahuna_unit(),
        ),
        (
            "kahuna-std/filter",
            <kahuna_std::modules::filter::Filter as kahuna_core::dynamic::DescribedUnit>::description(),
        ),
        (
            "kahuna-std/invert",
            kahuna_std::value_operators::arithmetic::invert_kahuna_unit(),
        ),
        ("kahuna-std/max", kahuna_std::value_operators::comparison::max_kahuna_unit()),
        ("kahuna-std/min", kahuna_std::value_operators::comparison::min_kahuna_unit()),
        (
            "kahuna-std/multiply",
            kahuna_std::value_operators::arithmetic::multiply_kahuna_unit(),
        ),
        (
            "kahuna-std/noise",
            <kahuna_std::modules::noise::Noise as kahuna_core::dynamic::DescribedUnit>::description(),
        ),
        (
            "kahuna-std/poly",
            <kahuna_std::regions::poly::Poly as kahuna_core::dynamic::DescribedUnit>::description(),
        ),
        (
            "kahuna-std/saw",
            <kahuna_std::modules::saw_osc::SawOsc as kahuna_core::dynamic::DescribedUnit>::description(),
        ),
        (
            "kahuna-std/scale-offset",
            kahuna_std::value_operators::arithmetic::scale_offset_kahuna_unit(),
        ),
        (
            "kahuna-std/sine",
            <kahuna_std::modules::sine_osc::SineOsc as kahuna_core::dynamic::DescribedUnit>::description(),
        ),
        (
            "kahuna-std/square",
            <kahuna_std::modules::square_osc::SquareOsc as kahuna_core::dynamic::DescribedUnit>::description(),
        ),
        (
            "kahuna-std/subtract",
            kahuna_std::value_operators::arithmetic::subtract_kahuna_unit(),
        ),
        (
            "kahuna-std/to-freq",
            <kahuna_std::converters::midi_event_to_frequency_parameter::MidiEventToFrequencyParameter as kahuna_core::dynamic::DescribedUnit>::description(),
        ),
        (
            "kahuna-std/to-gate",
            <kahuna_std::converters::midi_event_to_gate_parameter::MidiEventToGateParameter as kahuna_core::dynamic::DescribedUnit>::description(),
        ),
        (
            "kahuna-std/to-velocity",
            <kahuna_std::converters::midi_event_to_velocity_parameter::MidiEventToVelocityParameter as kahuna_core::dynamic::DescribedUnit>::description(),
        ),
        (
            "kahuna-std/triangle",
            <kahuna_std::modules::triangle_osc::TriangleOsc as kahuna_core::dynamic::DescribedUnit>::description(),
        ),
        (
            "kahuna-std/unison",
            <kahuna_std::regions::unison::Unison as kahuna_core::dynamic::DescribedUnit>::description(),
        ),
    ])
}
