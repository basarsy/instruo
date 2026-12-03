#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    process::ExitCode,
};

#[cfg(windows)]
mod gui;

fn main() -> ExitCode {
    // Before any window or monitor call: the recorder works in physical
    // pixels. An error means it is already set, which is fine.
    #[cfg(windows)]
    let _ = instruo_capture::enable_dpi_awareness();
    let mut args = std::env::args_os().skip(1);
    let first = args.next();
    if first.as_deref() == Some("--self-test".as_ref()) {
        return self_test(args.next());
    }
    start(first.map(PathBuf::from))
}

/// Runs before any window is created, so it works without a display.
fn self_test(dir: Option<OsString>) -> ExitCode {
    let Some(dir) = dir else {
        eprintln!("self-test failed: usage: instruo-app --self-test <session-dir>");
        return ExitCode::FAILURE;
    };
    match instruo_app::selftest::run(Path::new(&dir)) {
        Ok(line) => {
            println!("{line}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("self-test failed: {e:#}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(windows)]
fn start(session: Option<PathBuf>) -> ExitCode {
    gui::run(session)
}

#[cfg(not(windows))]
fn start(_session: Option<PathBuf>) -> ExitCode {
    eprintln!("instruo-app is Windows-only");
    ExitCode::FAILURE
}
