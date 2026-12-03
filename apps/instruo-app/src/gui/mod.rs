//! The editor window: the app shell and switching between the home screen
//! and the editor. All edits go through [`instruo_app::doc::Doc`].

mod canvas;
mod ctrl_alt;
mod details;
mod editor;
mod export;
mod fonts;
mod home;
mod ocr;
mod preview;
mod record;

use std::{path::PathBuf, process::ExitCode, sync::Arc};

use eframe::{
    egui::{self, Align, Layout, Response, Sense, Ui, UiBuilder, ViewportCommand},
    egui_wgpu::{WgpuSetup, WgpuSetupCreateNew},
    wgpu,
};
use instruo_app::doc::Doc;
use winit::platform::windows::EventLoopBuilderExtWindows;

use editor::Editor;
use home::{Action, Home};
use record::{Outcome, Recording};

const HOME_TITLE: &str = "Instruo";
/// The window's first size, in points.
const DEFAULT_SIZE: egui::Vec2 = egui::vec2(1200.0, 800.0);
/// The window's smallest size, except while it is the recording bar.
const MIN_SIZE: egui::Vec2 = egui::vec2(900.0, 600.0);

/// Opens the window, on the editor if `session` is given, else on the home
/// screen. Returns when the window is closed.
pub fn run(session: Option<PathBuf>) -> ExitCode {
    let Some(fonts) = fonts::load() else {
        fonts::report_missing();
        return ExitCode::FAILURE;
    };
    let dropped = ctrl_alt::Dropped::default();
    let result = eframe::run_native(
        HOME_TITLE,
        native_options(dropped.clone()),
        Box::new(move |cc| {
            cc.egui_ctx.set_fonts(fonts);
            Ok(Box::new(App::new(cc.egui_ctx.clone(), session, dropped)))
        }),
    );
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            rfd::MessageDialog::new()
                .set_level(rfd::MessageLevel::Error)
                .set_title(HOME_TITLE)
                .set_description(format!("Instruo can't open its window: {e}"))
                .set_buttons(rfd::MessageButtons::Ok)
                .show();
            ExitCode::FAILURE
        }
    }
}

fn native_options(dropped: ctrl_alt::Dropped) -> eframe::NativeOptions {
    let mut options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(HOME_TITLE)
            .with_inner_size(DEFAULT_SIZE)
            .with_min_inner_size(MIN_SIZE),
        event_loop_builder: Some(Box::new(move |builder| {
            builder.with_msg_hook(move |msg| ctrl_alt::note_message(msg, &dropped));
        })),
        ..Default::default()
    };
    options.wgpu_options.wgpu_setup = WgpuSetup::CreateNew(WgpuSetupCreateNew {
        native_adapter_selector: Some(Arc::new(pick_adapter)),
        ..WgpuSetupCreateNew::without_display_handle()
    });
    options
}

/// Picks a graphics adapter that can draw to the window. A real GPU is
/// preferred; the software adapter (WARP) is used only when nothing else
/// works, e.g. in a remote desktop or VM without GPU drivers.
fn pick_adapter(
    adapters: &[wgpu::Adapter],
    surface: Option<&wgpu::Surface<'_>>,
) -> Result<wgpu::Adapter, String> {
    let rank = |a: &wgpu::Adapter| {
        let info = a.get_info();
        let device = match info.device_type {
            wgpu::DeviceType::IntegratedGpu => 0,
            wgpu::DeviceType::DiscreteGpu => 1,
            wgpu::DeviceType::VirtualGpu | wgpu::DeviceType::Other => 2,
            wgpu::DeviceType::Cpu => 3,
        };
        let backend = match info.backend {
            wgpu::Backend::Dx12 => 0,
            wgpu::Backend::Vulkan => 1,
            _ => 2,
        };
        (device, backend)
    };
    adapters
        .iter()
        .filter(|a| surface.is_none_or(|s| a.is_surface_supported(s)))
        .min_by_key(|a| rank(a))
        .cloned()
        .ok_or_else(|| "no graphics adapter can draw this window".to_string())
}

enum Screen {
    Home(Home),
    Editor(Box<Editor>),
    /// The window is the recording bar.
    Recording(Box<Recording>),
}

struct App {
    ctx: egui::Context,
    screen: Screen,
    /// The window title last sent to the OS.
    title: String,
    /// Text typed with Ctrl+Left Alt that egui-winit dropped.
    dropped: ctrl_alt::Dropped,
}

impl App {
    fn new(ctx: egui::Context, session: Option<PathBuf>, dropped: ctrl_alt::Dropped) -> Self {
        let screen = match session {
            Some(dir) => open(&ctx, dir),
            None => Screen::Home(Home::new(None)),
        };
        App {
            ctx,
            screen,
            title: HOME_TITLE.to_string(),
            dropped,
        }
    }
}

/// The editor on `dir`, or the home screen saying why it can't be opened.
fn open(ctx: &egui::Context, dir: PathBuf) -> Screen {
    match Doc::open(&dir) {
        Ok(doc) => Screen::Editor(Box::new(Editor::new(doc, ctx))),
        Err(e) => Screen::Home(Home::new(Some(format!("{e:#}")))),
    }
}

impl eframe::App for App {
    fn raw_input_hook(&mut self, _ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        let dropped = std::mem::take(&mut *self.dropped.borrow_mut());
        ctrl_alt::restore(&mut raw_input.events, dropped);
    }

    fn ui(&mut self, ui: &mut Ui, frame: &mut eframe::Frame) {
        let next = match &mut self.screen {
            Screen::Home(home) => home.ui(ui).map(|action| match action {
                Action::Open(dir) => open(&self.ctx, dir),
                Action::Record(title) => match Recording::start(&self.ctx, frame, title) {
                    Ok(recording) => Screen::Recording(Box::new(recording)),
                    Err(label) => Screen::Home(Home::new(Some(label))),
                },
            }),
            Screen::Editor(editor) => editor.ui(ui).then(|| Screen::Home(Home::new(None))),
            Screen::Recording(recording) => recording.ui(ui).map(|outcome| match outcome {
                Outcome::Open(dir) => open(&self.ctx, dir),
                Outcome::Home {
                    message,
                    error: true,
                } => Screen::Home(Home::new(Some(message))),
                Outcome::Home {
                    message,
                    error: false,
                } => Screen::Home(Home::with_notice(message)),
            }),
        };
        if let Some(next) = next {
            self.screen = next;
        }
        let title = match &self.screen {
            Screen::Home(_) | Screen::Recording(_) => HOME_TITLE.to_string(),
            Screen::Editor(editor) => format!("{} – {HOME_TITLE}", editor.doc.title()),
        };
        if title != self.title {
            ui.ctx()
                .send_viewport_cmd(ViewportCommand::Title(title.clone()));
            self.title = title;
        }
    }

    fn on_exit(&mut self) {
        match &mut self.screen {
            Screen::Editor(editor) => editor.on_exit(),
            Screen::Recording(recording) => recording.on_exit(),
            Screen::Home(_) => {}
        }
    }
}

/// A full-width clickable row of `height`, highlighted when selected or
/// hovered; `contents` draws inside it (widgets added there take clicks
/// before the row does).
fn row(ui: &mut Ui, height: f32, selected: bool, contents: impl FnOnce(&mut Ui, bool)) -> Response {
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), height), Sense::click());
    let hovered = ui.rect_contains_pointer(rect);
    let visuals = ui.visuals();
    let fill = if selected {
        Some(visuals.selection.bg_fill)
    } else if hovered {
        Some(visuals.widgets.hovered.weak_bg_fill)
    } else {
        None
    };
    if let Some(fill) = fill {
        ui.painter().rect_filled(rect, 4.0, fill);
    }
    let mut child = ui.new_child(
        UiBuilder::new()
            .max_rect(rect.shrink2(egui::vec2(8.0, 4.0)))
            .layout(Layout::top_down(Align::Min)),
    );
    contents(&mut child, hovered);
    response
}

/// A sentence's visible text on one line (bold markers and escapes removed).
fn one_line(markdown: &str) -> String {
    instruo_core::text::parse_markdown_bold(markdown)
        .iter()
        .map(|r| r.text.as_str())
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}
