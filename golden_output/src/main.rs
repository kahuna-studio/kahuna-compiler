use kahuna_runtime::run_standalone;
use kahuna_synth::patch::Patch;
use std::process::ExitCode;

fn main() -> ExitCode {
  let result = run_standalone(2048, |sample_rate, max_buffer_size, factory| {
    Patch::new(sample_rate, max_buffer_size, factory).0
  });
  match result {
    Ok(()) => ExitCode::SUCCESS,
    Err(error) => {
      eprintln!("Error: {error}");
      ExitCode::FAILURE
    }
  }
}
