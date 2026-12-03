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
    #[cfg(windows)]
    attach_parent_console();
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

/// Release builds are GUI programs, which start without a console, so the
/// self-test result would not show in the terminal that ran it. This attaches
/// to that terminal's console and points stdout and stderr at it where they
/// have no handle. A handle that was passed in (output redirected to a file or
/// pipe) is kept: attaching replaces it, so it is put back. Without a parent
/// console (started from Explorer), nothing changes.
#[cfg(windows)]
fn attach_parent_console() {
    use std::os::windows::io::IntoRawHandle;
    use windows::Win32::{
        Foundation::HANDLE,
        System::Console::{
            ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_ERROR_HANDLE, STD_HANDLE,
            STD_OUTPUT_HANDLE, SetStdHandle,
        },
    };

    fn current(which: STD_HANDLE) -> Option<HANDLE> {
        // SAFETY: plain query of this process's standard handle.
        unsafe { GetStdHandle(which) }
            .ok()
            .filter(|h| !h.is_invalid())
    }

    let inherited = [STD_OUTPUT_HANDLE, STD_ERROR_HANDLE].map(|which| (which, current(which)));
    if inherited.iter().all(|(_, h)| h.is_some()) {
        return;
    }
    // SAFETY: attaching to the parent's console; fails harmlessly without one.
    if unsafe { AttachConsole(ATTACH_PARENT_PROCESS) }.is_err() {
        return;
    }
    for (which, handle) in inherited {
        let handle = match handle {
            Some(handle) => handle,
            // Attaching normally sets the missing handles already.
            None if current(which).is_some() => continue,
            None => match std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open("CONOUT$")
            {
                // Kept open for the life of the process.
                Ok(console) => HANDLE(console.into_raw_handle()),
                Err(_) => continue,
            },
        };
        // SAFETY: `handle` is an open handle of this process that is never closed.
        let _ = unsafe { SetStdHandle(which, handle) };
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
