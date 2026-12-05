use std::process::ExitCode;

use clap::Parser;
use shift_out_cli::{Cli, run};
use shift_out_core::platform::macos::MacOs;

fn main() -> ExitCode {
    let cli = Cli::parse();
    let result = run(
        &cli,
        &MacOs,
        &mut std::io::stdin().lock(),
        &mut std::io::stdout().lock(),
    );
    match result {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        // The reader went away (`shift-out junk | head`): not an error worth reporting.
        Err(err)
            if err
                .downcast_ref::<std::io::Error>()
                .is_some_and(|e| e.kind() == std::io::ErrorKind::BrokenPipe) =>
        {
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("shift-out: {err}");
            ExitCode::from(2)
        }
    }
}
