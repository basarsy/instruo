//! Drives the real `instruo` binary on a temp session with an `edits.json`.

use std::{
    fs,
    path::PathBuf,
    process::{Command, Output},
};

use instruo_core::{
    Action, ControlKind, ElementInfo, MouseButton, Point, Session, Step, Timestamp, WindowInfo,
    edits::{EDITS_FILE, Edits},
};

struct Fixture {
    dir: PathBuf,
}

impl Fixture {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("instruo-cli-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self { dir }
    }

    /// Three click steps labelled Alpha, Beta, Gamma; returns the session.
    fn session(&self) -> Session {
        let mut session = Session::new("Demo", Timestamp::UNIX_EPOCH);
        for (i, label) in ["Alpha", "Beta", "Gamma"].into_iter().enumerate() {
            session.steps.push(Step {
                at_ms: i as u64 * 1000,
                action: Action::Click {
                    button: MouseButton::Left,
                },
                point: Some(Point { x: 10, y: 10 }),
                element: Some(ElementInfo {
                    name: label.to_string(),
                    control: Some(ControlKind::Button),
                    automation_id: String::new(),
                    class_name: String::new(),
                    bounds: None,
                    is_password: false,
                    checked: None,
                }),
                window: WindowInfo {
                    title: "App".to_string(),
                    process: String::new(),
                    bounds: None,
                },
                screenshot: None,
                text: None,
                manual_redactions: Vec::new(),
            });
        }
        session.save(&self.dir).unwrap();
        session
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_instruo"))
            .args(args)
            .arg(&self.dir)
            .output()
            .unwrap()
    }

    fn export(&self, extra: &[&str]) -> Output {
        let md = self.dir.join("out");
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_instruo"));
        cmd.arg("export")
            .arg(&self.dir)
            .arg("--md")
            .arg(&md)
            .arg("--no-ocr")
            .args(extra);
        cmd.output().unwrap()
    }

    fn procedure(&self) -> String {
        fs::read_to_string(self.dir.join("out").join("procedure.md")).unwrap()
    }

    fn edits(&self, session: &Session) -> Edits {
        let mut edits = Edits::for_session(session);
        edits.steps[0].text = Some("Open the **Suppliers** page.".to_string());
        edits.steps[1].deleted = true;
        edits.document.purpose = "Onboard a supplier.".to_string();
        edits
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

#[test]
fn export_applies_edits() {
    let f = Fixture::new("export-applies");
    let session = f.session();
    f.edits(&session).save(&f.dir).unwrap();
    let out = f.export(&[]);
    assert!(out.status.success(), "{}", stderr(&out));
    let md = f.procedure();
    assert!(md.contains("Open the **Suppliers** page."), "{md}");
    assert!(md.contains("Onboard a supplier."), "{md}");
    assert!(!md.contains("Beta"), "{md}");
}

#[test]
fn ignore_edits_exports_as_recorded() {
    let f = Fixture::new("ignore-edits");
    let session = f.session();
    f.edits(&session).save(&f.dir).unwrap();
    let out = f.export(&["--ignore-edits"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let md = f.procedure();
    assert!(md.contains("Beta"), "{md}");
    assert!(!md.contains("Open the **Suppliers** page."), "{md}");
    assert!(!md.contains("Onboard a supplier."), "{md}");
}

#[test]
fn cli_flag_overrides_file_doc_number() {
    let f = Fixture::new("doc-number");
    let session = f.session();
    let mut edits = Edits::for_session(&session);
    edits.document.doc_number = "WI-1".to_string();
    edits.save(&f.dir).unwrap();
    let out = f.export(&["--doc-number", "WI-2"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let md = f.procedure();
    assert!(md.contains("WI-2"), "{md}");
    assert!(!md.contains("WI-1"), "{md}");
}

#[test]
fn all_steps_deleted_fails() {
    let f = Fixture::new("all-deleted");
    let session = f.session();
    let mut edits = Edits::for_session(&session);
    for entry in &mut edits.steps {
        entry.deleted = true;
    }
    edits.save(&f.dir).unwrap();
    let out = f.export(&[]);
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("session has no steps"),
        "{}",
        stderr(&out)
    );
}

#[test]
fn bad_edits_file_fails_with_hint() {
    let f = Fixture::new("bad-edits");
    f.session();
    fs::write(f.dir.join(EDITS_FILE), "{").unwrap();
    let out = f.export(&[]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("--ignore-edits"), "{}", stderr(&out));
    assert_eq!(fs::read(f.dir.join(EDITS_FILE)).unwrap(), b"{");

    let shown = f.run(&["show"]);
    assert!(!shown.status.success());
    assert!(
        stderr(&shown).contains("--ignore-edits"),
        "{}",
        stderr(&shown)
    );
}

#[test]
fn edited_text_is_redacted() {
    let f = Fixture::new("edited-redacted");
    let session = f.session();
    let mut edits = Edits::for_session(&session);
    edits.steps[0].text = Some("Mail jane@example.com".to_string());
    edits.save(&f.dir).unwrap();
    let out = f.export(&[]);
    assert!(out.status.success(), "{}", stderr(&out));
    let md = f.procedure();
    assert!(md.contains(r"\[REDACTED\]"), "{md}");
    assert!(!md.contains("jane@example.com"), "{md}");
}

#[test]
fn escaped_email_in_bold_override_is_redacted() {
    let f = Fixture::new("escaped-email");
    let session = f.session();
    let mut edits = Edits::for_session(&session);
    edits.steps[0].text = Some(r"Mail **john\_doe@example.com** today".to_string());
    edits.save(&f.dir).unwrap();
    let out = f.export(&[]);
    assert!(out.status.success(), "{}", stderr(&out));
    let md = f.procedure();
    assert!(md.contains(r"\[REDACTED\]"), "{md}");
    // "john" alone is the local part leaking in front of the replacement.
    for leak in ["john_doe", r"john\_doe", "example.com", "john"] {
        assert!(!md.contains(leak), "{leak} in {md}");
    }
}

/// Edits that put the black-out term `Northwind` in a step's text, the title
/// and the purpose.
fn term_edits(session: &Session) -> Edits {
    let mut edits = Edits::for_session(session);
    edits.steps[0].text = Some("Open the Northwind account.".to_string());
    edits.document.title = Some("Northwind onboarding".to_string());
    edits.document.purpose = "Set up Northwind.".to_string();
    edits.redaction.always_black_out = vec!["northwind".to_string()];
    edits
}

#[test]
fn black_out_terms_reach_step_text_title_and_purpose() {
    let f = Fixture::new("black-out-terms");
    let session = f.session();
    term_edits(&session).save(&f.dir).unwrap();
    let out = f.export(&[]);
    assert!(out.status.success(), "{}", stderr(&out));
    let md = f.procedure();
    assert!(!md.contains("Northwind"), "{md}");
    assert!(md.contains(r"# \[REDACTED\] onboarding"), "{md}");
    assert!(md.contains(r"Open the \[REDACTED\] account."), "{md}");
    assert!(md.contains(r"Set up \[REDACTED\]."), "{md}");
}

#[test]
fn author_flag_is_redacted() {
    let f = Fixture::new("author-redacted");
    f.session();
    let out = f.export(&["--author", "jane@example.com"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let md = f.procedure();
    assert!(md.contains(r"| **Author** | \[REDACTED\] |"), "{md}");
    assert!(!md.contains("jane@example.com"), "{md}");
}

#[test]
fn no_redact_leaves_terms_and_emails_as_written() {
    let f = Fixture::new("no-redact");
    let session = f.session();
    term_edits(&session).save(&f.dir).unwrap();
    let out = f.export(&["--no-redact", "--author", "jane@example.com"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let md = f.procedure();
    assert!(md.contains("# Northwind onboarding"), "{md}");
    assert!(md.contains("Open the Northwind account."), "{md}");
    assert!(md.contains("Set up Northwind."), "{md}");
    assert!(md.contains("jane@example.com"), "{md}");
    assert!(!md.contains("REDACTED"), "{md}");
}

#[test]
fn show_prints_edited_steps() {
    let f = Fixture::new("show-edited");
    let session = f.session();
    f.edits(&session).save(&f.dir).unwrap();
    let out = f.run(&["show"]);
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(text.contains("Open the **Suppliers** page."), "{text}");
    assert!(!text.contains("Beta"), "{text}");
    let out = f.run(&["show", "--ignore-edits"]);
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(text.contains("Beta"), "{text}");
}
