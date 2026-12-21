//! `scenery-agent.exe`: the Scenery tray icon (and, with the Package plan,
//! the supervisor) for Windows. A GUI-subsystem program: no console.

#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
fn main() {
    use scenery_agent::runner::Runner;
    use scenery_agent::win::{run, runner_path, RunnerRestart};

    let restart = RunnerRestart::new(Runner::at(runner_path()));
    std::process::exit(run(Box::new(restart)));
}

#[cfg(not(windows))]
fn main() {
    eprintln!("scenery-agent runs on Windows only");
    std::process::exit(2);
}
