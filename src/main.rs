use std::process::ExitCode;

use aw_limiter::{cli, error::Error};
use clap::Parser;

#[tokio::main]
async fn main() -> ExitCode {
    let cli = cli::Cli::parse();
    match cli::run(cli).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("aw-limiter: {error}");
            ExitCode::from(match error {
                Error::DaemonUnavailable(_) => 3,
                Error::UnsupportedDesktop(_)
                | Error::BackendUnavailable(_)
                | Error::UnsupportedOperation(_) => 4,
                Error::Config(_) => 2,
                _ => 1,
            })
        }
    }
}
