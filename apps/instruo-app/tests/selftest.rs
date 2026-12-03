//! Runs the built `instruo-app.exe --self-test` on a small recording.

#![cfg(windows)]

use std::{fs, process::Command};

use instruo_core::{Action, MouseButton, Point, Session, Step, Timestamp, WindowInfo};

#[test]
fn self_test_flag_runs_without_a_window() {
    let dir = std::env::temp_dir().join(format!("instruo-app-selftest-bin-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let mut s = Session::new("t", Timestamp::UNIX_EPOCH);
    s.steps.push(Step {
        at_ms: 0,
        action: Action::Click {
            button: MouseButton::Left,
        },
        point: Some(Point { x: 1, y: 1 }),
        element: None,
        window: WindowInfo::default(),
        screenshot: None,
        text: None,
        manual_redactions: Vec::new(),
    });
    s.save(&dir).unwrap();

    let out = Command::new(env!("CARGO_BIN_EXE_instruo-app"))
        .arg("--self-test")
        .arg(&dir)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "exit {:?}: {stdout}", out.status);
    assert!(stdout.starts_with("self-test ok:"), "stdout: {stdout}");
    fs::remove_dir_all(&dir).unwrap();
}
