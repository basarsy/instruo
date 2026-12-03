//! The screenshot preview: the rendered image, and drawing or removing the
//! boxes the user blacks out. Automatic masks are part of the image and
//! cannot be clicked.

use eframe::egui::{
    self, Color32, Pos2, Rect as UiRect, Sense, Stroke, StrokeKind, TextureHandle, Ui, pos2, vec2,
};
use instruo_core::Rect;
use instruo_export::render::{RenderedStep, box_from_drag};

const HOVER: Color32 = Color32::from_rgb(255, 140, 0);
const DRAG_FILL: Color32 = Color32::from_rgba_premultiplied(0, 0, 0, 110);
/// Room kept below the image for its caption.
const CAPTION_ROOM: f32 = 28.0;

pub enum Action {
    Add(Rect),
    Remove(usize),
}

/// Drag state kept between frames.
#[derive(Default)]
pub struct Canvas {
    /// Where the current drag started, in image pixels.
    drag_from: Option<(f32, f32)>,
}

impl Canvas {
    /// Draws `rendered` scaled to fit, with `boxes` (every box drawn on this
    /// screenshot, screen coordinates) hoverable and removable when
    /// `editable`; `Action::Remove` gives an index into `boxes`. When
    /// `stale`, the boxes are also filled black, since the image may not
    /// show the newest ones yet.
    pub fn show(
        &mut self,
        ui: &mut Ui,
        rendered: &RenderedStep,
        texture: &TextureHandle,
        boxes: &[Rect],
        editable: bool,
        stale: bool,
    ) -> Option<Action> {
        let (w, h) = (
            rendered.image.width() as f32,
            rendered.image.height() as f32,
        );
        let natural = vec2(w, h) / ui.ctx().pixels_per_point();
        let room = vec2(
            ui.available_width(),
            (ui.available_height() - CAPTION_ROOM).max(120.0),
        );
        let fit = (room.x / natural.x).min(room.y / natural.y).min(1.0);
        let sense = if editable {
            Sense::click_and_drag()
        } else {
            Sense::hover()
        };
        let (rect, response) = ui.allocate_exact_size(natural * fit, sense);
        let to_image = |p: Pos2| {
            (
                (p.x - rect.min.x) * w / rect.width(),
                (p.y - rect.min.y) * h / rect.height(),
            )
        };
        let to_ui = |r: [f32; 4]| {
            let (sx, sy) = (rect.width() / w, rect.height() / h);
            UiRect::from_min_max(
                pos2(rect.min.x + r[0] * sx, rect.min.y + r[1] * sy),
                pos2(rect.min.x + r[2] * sx, rect.min.y + r[3] * sy),
            )
        };
        let painter = ui.painter_at(rect);
        let uv = UiRect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
        painter.image(texture.id(), rect, uv, Color32::WHITE);

        let shown: Vec<UiRect> = boxes
            .iter()
            .map(|b| to_ui(rendered.screen_rect_to_image(*b)))
            .collect();
        if stale {
            for r in &shown {
                painter.rect_filled(*r, 0.0, Color32::BLACK);
            }
            let corner = rect.right_top() + vec2(-28.0, 8.0);
            egui::Spinner::new().paint_at(ui, UiRect::from_min_size(corner, vec2(20.0, 20.0)));
        }
        if !editable {
            self.drag_from = None;
            return None;
        }

        let mut action = None;
        if response.drag_started() {
            let from = ui.input(|i| i.pointer.press_origin());
            self.drag_from = from.map(to_image);
        }
        let pointer = response.interact_pointer_pos().or(response.hover_pos());
        if let (Some(from), Some(now)) = (self.drag_from, pointer) {
            let a = to_ui([from.0, from.1, from.0, from.1]).min;
            let selection = UiRect::from_two_pos(a, now).intersect(rect);
            if response.dragged() {
                painter.rect_filled(selection, 0.0, DRAG_FILL);
                painter.rect_stroke(selection, 0.0, Stroke::new(1.0, HOVER), StrokeKind::Inside);
            }
            if response.drag_stopped() {
                self.drag_from = None;
                action = box_from_drag(rendered, from, to_image(now)).map(Action::Add);
            }
        }
        if self.drag_from.is_some() && !response.dragged() && !response.drag_stopped() {
            self.drag_from = None;
        }

        // The topmost box under the pointer, if not dragging.
        let hit = |p: Pos2| shown.iter().rposition(|r| r.contains(p));
        if self.drag_from.is_none() && action.is_none() {
            if let Some(i) = response.hover_pos().and_then(hit) {
                painter.rect_stroke(shown[i], 0.0, Stroke::new(2.0, HOVER), StrokeKind::Inside);
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            } else if response.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
            }
            if response.clicked()
                && let Some(i) = response.interact_pointer_pos().and_then(hit)
            {
                action = Some(Action::Remove(i));
            }
        }
        action
    }
}
