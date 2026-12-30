use kahuna_core::{KahunaConverter, KahunaModule, ModuleEnv};
use kahuna_unit::{kahuna_converter, kahuna_module};

#[kahuna_module]
struct Counter {
    blocks: u32,

    #[output]
    count: Parameter<f32>,
}

impl Counter {
    fn init(_env: &ModuleEnv) -> Self {
        Self { blocks: 0 }
    }

    fn process(&mut self, _inputs: &CounterInputs<'_>, _outputs: &mut CounterOutputs<'_>) {
        self.blocks += 1;
    }
}

#[kahuna_converter]
struct History {
    values: Vec<f32>,

    #[input]
    value: Parameter<f32>,

    #[output]
    out: Parameter<f32>,
}

impl History {
    fn init(_env: &ModuleEnv) -> Self {
        Self { values: Vec::with_capacity(8) }
    }

    pub fn reset(&mut self, _env: &ModuleEnv) {
        self.values.clear();
    }

    fn process(&mut self, value: f32, out: &mut f32) {
        self.values.push(value);
        *out = value;
    }
}

const ENV: ModuleEnv = ModuleEnv { sample_rate: 48_000, max_buffer_size: 64 };

#[test]
fn a_unit_without_a_reset_is_initialized_again() {
    let mut counter = <Counter as KahunaModule>::new(&ENV);
    let mut count = 0.0;
    counter.process(&CounterInputs::new(), &mut CounterOutputs::new(&mut count));

    counter.restart(&ENV);

    assert_eq!(counter.blocks, 0);
}

#[test]
fn a_reset_of_the_unit_takes_the_place_of_init() {
    let mut history = <History as KahunaConverter>::new(&ENV);
    let mut out = 0.0;
    history.process(1.0, &mut out);
    let buffer = history.values.as_ptr();

    history.restart(&ENV);

    assert!(history.values.is_empty());
    assert_eq!(history.values.as_ptr(), buffer);
}
