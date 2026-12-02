//! Exports a session containing sensitive values and checks that they reach
//! neither the document text nor the screenshot pixels.

use std::{fs, io::Read, path::PathBuf};

use image::{Rgba, RgbaImage};
use sop_core::{
    Action, ElementInfo, MouseButton, Point, Rect, Screenshot, Session, Step, Timestamp,
    WindowInfo,
    redact::{Exclusions, Redactor, redact},
};
use sop_export::{ExportOptions, RenderOptions, write_docx, write_markdown};

const SECRET: &str = "jane.doe@example.com";
const WHITE: Rgba<u8> = Rgba([255, 255, 255, 255]);
const FIELD: Rect = Rect {
    left: 20,
    top: 20,
    right: 120,
    bottom: 40,
};

fn temp_dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("sop-export-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(d.join("shots")).unwrap();
    d
}

fn step(action: Action, window: &WindowInfo, shot: &str) -> Step {
    Step {
        at_ms: 0,
        point: matches!(action, Action::Click { .. }).then_some(Point { x: 70, y: 30 }),
        action,
        element: Some(ElementInfo {
            name: "Email".into(),
            bounds: Some(FIELD),
            ..Default::default()
        }),
        window: window.clone(),
        screenshot: Some(Screenshot {
            file: shot.into(),
            origin: Point::default(),
            width: 200,
            height: 100,
        }),
    }
}

/// A session whose window title and typed value contain [`SECRET`], with
/// all-white screenshots.
fn session(dir: &std::path::Path) -> Session {
    let window = WindowInfo {
        title: format!("Contact {SECRET}"),
        process: "crm.exe".into(),
        bounds: None,
    };
    for f in ["shots/0001.png", "shots/0002.png"] {
        RgbaImage::from_pixel(200, 100, WHITE)
            .save(dir.join(f))
            .unwrap();
    }
    let mut s = Session::new("Update contact", Timestamp::UNIX_EPOCH);
    s.steps = vec![
        step(
            Action::Click {
                button: MouseButton::Left,
            },
            &window,
            "shots/0001.png",
        ),
        step(
            Action::EnterText {
                text: SECRET.into(),
            },
            &window,
            "shots/0002.png",
        ),
    ];
    s
}

fn opts() -> ExportOptions {
    ExportOptions {
        render: RenderOptions {
            crop_to_window: false,
            ..Default::default()
        },
        ..Default::default()
    }
}

#[test]
fn markdown_export_redacts_text_and_field_pixels() {
    let dir = temp_dir("md");
    let s = session(&dir);
    let r = redact(&s, &Redactor::new(&[]).unwrap(), &Exclusions::default());
    let out = dir.join("md");
    write_markdown(&dir, &r, &opts(), &out).unwrap();

    let md = fs::read_to_string(out.join("procedure.md")).unwrap();
    assert!(!md.contains("example.com"), "{md}");
    assert!(md.contains("REDACTED"), "{md}");

    for img in ["step-001.png", "step-002.png"] {
        let img = image::open(out.join("images").join(img))
            .unwrap()
            .into_rgba8();
        assert_eq!(*img.get_pixel(70, 30), Rgba([0, 0, 0, 255]), "field");
        assert_eq!(*img.get_pixel(190, 90), WHITE, "rest of the screen");
    }
    fs::remove_dir_all(&dir).unwrap();
}

/// Text content of an exported .docx, read back through docx-rs.
fn docx_json(redactor: &Redactor, name: &str) -> String {
    let dir = temp_dir(name);
    let s = session(&dir);
    let r = redact(&s, redactor, &Exclusions::default());
    let out = dir.join("out.docx");
    write_docx(&dir, &r, &opts(), &out).unwrap();
    let mut bytes = Vec::new();
    fs::File::open(&out)
        .unwrap()
        .read_to_end(&mut bytes)
        .unwrap();
    fs::remove_dir_all(&dir).unwrap();
    docx_rs::read_docx(&bytes).unwrap().json()
}

#[test]
fn docx_export_redacts_text() {
    let json = docx_json(&Redactor::new(&[]).unwrap(), "docx");
    assert!(!json.contains("example.com"));
    assert!(json.contains("REDACTED"));
}

#[test]
fn docx_check_would_catch_a_leak() {
    // Guards the test above against passing vacuously.
    assert!(docx_json(&Redactor::disabled(), "docx-plain").contains(SECRET));
}

#[test]
fn export_refuses_a_session_changed_after_redaction() {
    let dir = temp_dir("stale");
    let s = session(&dir);
    let mut r = redact(&s, &Redactor::new(&[]).unwrap(), &Exclusions::default());
    r.session.steps.push(r.session.steps[0].clone());
    let err = write_markdown(&dir, &r, &opts(), &dir.join("md")).unwrap_err();
    assert!(
        format!("{err:#}").contains("redaction mask missing"),
        "{err:#}"
    );
    fs::remove_dir_all(&dir).unwrap();
}
