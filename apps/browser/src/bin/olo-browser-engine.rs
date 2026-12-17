//! Browser starts this worker with a private socket as its standard input.
fn main() -> std::process::ExitCode {
    olo_crash::install();
    match olo_browser_engine::serve() {
        Ok(0) => std::process::ExitCode::SUCCESS,
        Ok(_) => std::process::ExitCode::FAILURE,
        Err(error) => {
            eprintln!("Browser could not start its engine. {error}");
            std::process::ExitCode::FAILURE
        }
    }
}
