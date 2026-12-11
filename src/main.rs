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
            ExitCode::from(error_exit_code(&error))
        }
    }
}

fn error_exit_code(error: &Error) -> u8 {
    match error {
        Error::DaemonUnavailable(_) => 3,
        Error::UnsupportedDesktop(_)
        | Error::BackendUnavailable(_)
        | Error::MissingGnomeExtension
        | Error::MissingKWinScript
        | Error::UnsupportedOperation(_) => 4,
        Error::Config(_) => 2,
        _ => 1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unsupported_backend_operations_use_exit_code_four() {
        assert_eq!(
            error_exit_code(&Error::UnsupportedOperation("minimize".into())),
            4
        );
        assert_eq!(error_exit_code(&Error::BackendUnavailable("x11".into())), 4);
        assert_eq!(error_exit_code(&Error::Config("invalid policy".into())), 2);
    }
}
