use std::process::ExitCode;

fn main() -> ExitCode {
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("aw-limiter native host: could not start async runtime: {error}");
            return ExitCode::FAILURE;
        }
    };
    let result = runtime.block_on(aw_limiter::native_host::run_from_args());
    // Tokio stdin is backed by a blocking read that cannot be cancelled. Avoid
    // waiting for that worker when the daemon disconnects while Brave keeps the
    // native messaging pipe open; closing stdout makes the extension clear rules.
    runtime.shutdown_background();
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("aw-limiter native host: {error}");
            ExitCode::from(1)
        }
    }
}
