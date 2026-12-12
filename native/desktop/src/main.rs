#[cfg(windows)]
mod capture;
#[cfg(windows)]
mod host;
#[cfg(windows)]
mod webview;
#[cfg(windows)]
mod worldstate;

fn main() -> std::process::ExitCode {
    #[cfg(windows)]
    let result = host::run();
    #[cfg(not(windows))]
    let result: Result<(), String> = Err("The Rust desktop preview requires Windows.".into());
    if let Err(error) = result {
        eprintln!("Everything Warframe desktop: {error}");
        return std::process::ExitCode::FAILURE;
    }
    std::process::ExitCode::SUCCESS
}
