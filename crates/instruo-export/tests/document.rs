//! Purpose, Scope and Prerequisites in the Word and Markdown exports.

use std::{fs, io::Read, path::PathBuf};

use instruo_core::{
    Session, Timestamp,
    redact::{Exclusions, Redactor, redact},
};
use instruo_export::{ExportOptions, write_docx, write_markdown};

fn temp_dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("instruo-export-doc-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

fn redacted() -> instruo_core::redact::Redacted {
    let s = Session::new("Register supplier", Timestamp::UNIX_EPOCH);
    redact(&s, &Redactor::disabled(), &Exclusions::default())
}

fn markdown(name: &str, opts: &ExportOptions) -> String {
    let dir = temp_dir(name);
    let out = dir.join("md");
    write_markdown(&dir, &redacted(), opts, &out).unwrap();
    let md = fs::read_to_string(out.join("procedure.md")).unwrap();
    fs::remove_dir_all(&dir).unwrap();
    md
}

fn docx_json(opts: &ExportOptions, name: &str) -> String {
    let dir = temp_dir(name);
    let out = dir.join("out.docx");
    write_docx(&dir, &redacted(), opts, &out).unwrap();
    let mut bytes = Vec::new();
    fs::File::open(&out)
        .unwrap()
        .read_to_end(&mut bytes)
        .unwrap();
    fs::remove_dir_all(&dir).unwrap();
    docx_rs::read_docx(&bytes).unwrap().json()
}

#[test]
fn docx_shows_purpose_and_placeholder() {
    let opts = ExportOptions {
        purpose: "Register suppliers.\nOnly for EU vendors.".into(),
        ..Default::default()
    };
    let json = docx_json(&opts, "docx");
    assert!(json.contains("Register suppliers."), "{json}");
    assert!(json.contains("Only for EU vendors."), "{json}");
    // The control table also has placeholders, so compare with the default:
    // Purpose lost its placeholder; Scope and Prerequisites kept theirs.
    let blank = docx_json(&ExportOptions::default(), "docx-blank");
    let n = |s: &str| s.matches("[To be completed]").count();
    assert!(n(&json) >= 2, "{json}");
    assert_eq!(n(&json) + 1, n(&blank));
}

#[test]
fn markdown_sections_only_when_filled() {
    let md = markdown(
        "md-scope",
        &ExportOptions {
            scope: "Purchasing team".into(),
            ..Default::default()
        },
    );
    assert!(
        md.contains("## Scope\n\nPurchasing team\n\n## Procedure"),
        "{md}"
    );
    assert!(!md.contains("## Purpose"), "{md}");
    assert!(!md.contains("## Prerequisites"), "{md}");
}

#[test]
fn markdown_detail_lines_are_separate_paragraphs() {
    let md = markdown(
        "md-lines",
        &ExportOptions {
            purpose: "Register suppliers.\nOnly for EU vendors.\n\nNot for refunds.".into(),
            ..Default::default()
        },
    );
    assert!(
        md.contains(
            "## Purpose\n\nRegister suppliers.\n\nOnly for EU vendors.\n\nNot for refunds.\n\n## Procedure"
        ),
        "{md}"
    );
}

#[test]
fn markdown_unchanged_without_details() {
    let md = markdown("md-default", &ExportOptions::default());
    let row = md.find("| **Recorded on** | ").expect("row");
    let rest = &md[row..];
    let end = rest.find('\n').unwrap();
    assert!(rest[end..].starts_with("\n\n## Procedure\n"), "{md}");
    for h in ["## Purpose", "## Scope", "## Prerequisites"] {
        assert!(!md.contains(h), "{md}");
    }
}
