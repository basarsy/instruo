//! `instruo edit` must say so when the editor is not installed next to it.

use std::{fs, process::Command};

#[test]
fn edit_without_app_fails_with_message() {
    let dir = std::env::temp_dir().join(format!("instruo-cli-edit-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    // `cargo test` builds every workspace binary, so the original folder does
    // contain instruo-app.exe; a lone copy does not. The copy goes one folder
    // down, because the editor is also looked for in the parent folder.
    fs::create_dir_all(dir.join("cli")).unwrap();
    let exe = dir.join("cli").join(
        std::path::Path::new(env!("CARGO_BIN_EXE_instruo"))
            .file_name()
            .unwrap(),
    );
    fs::copy(env!("CARGO_BIN_EXE_instruo"), &exe).unwrap();
    let session = dir.join("rec");
    fs::create_dir_all(&session).unwrap();
    instruo_core::Session::new("t", instruo_core::Timestamp::UNIX_EPOCH)
        .save(&session)
        .unwrap();

    let out = Command::new(&exe)
        .arg("edit")
        .arg(&session)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success());
    assert!(
        stderr
            .contains("instruo-app.exe was not found next to instruo.exe or in its parent folder"),
        "{stderr}"
    );
    fs::remove_dir_all(&dir).unwrap();
}
