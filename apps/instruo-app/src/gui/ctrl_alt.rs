//! Characters typed with Ctrl+Left Alt standing in for AltGr.
//!
//! Windows treats Ctrl+Alt as AltGr, so on the Turkish Q layout Ctrl+Alt+Q
//! types "@" and Ctrl+Alt+ı types "i". SendKeys, auto-type and
//! accessibility tools press it that way (SendKeys "i" on Turkish Q is
//! Ctrl+Left Alt+ı), and so do people without a right Alt key.
//!
//! winit 0.30.13 hides Ctrl and Alt only while the right Alt is down
//! (`keyboard_layout.rs`, `filter_out_altgr`), so it reports these keys as
//! Ctrl+Alt. egui-winit 0.38.0 then drops their text, because it never
//! inserts text while Ctrl is held (`State::on_keyboard_input`), and the
//! key reaches egui as a Ctrl shortcut: Ctrl+Alt+Q ("@") matches egui's
//! default quit shortcut Ctrl+Q and closes the app.
//!
//! The workaround: a winit message hook notes each such character as
//! Windows delivers it (`WM_CHAR`), and before each frame the character is
//! put back after its key press, and that key press loses Ctrl and Alt, as
//! winit does for the right Alt.

use std::{cell::RefCell, collections::VecDeque, ffi::c_void, rc::Rc};

use eframe::egui::{Event, Modifiers};
use windows::Win32::UI::{
    Input::KeyboardAndMouse::{GetKeyState, VIRTUAL_KEY, VK_CONTROL, VK_MENU, VK_RMENU},
    WindowsAndMessaging::{MSG, WM_CHAR},
};

/// Characters that egui-winit dropped, oldest first. Filled by the message
/// hook and emptied before each frame, both on the event-loop thread.
pub type Dropped = Rc<RefCell<VecDeque<String>>>;

/// For `EventLoopBuilderExtWindows::with_msg_hook`: notes the character of
/// a `WM_CHAR` typed while Ctrl and the left Alt are down. Never swallows
/// the message.
pub fn note_message(msg: *const c_void, dropped: &Dropped) -> bool {
    // SAFETY: winit calls the hook with a pointer to the MSG it just got
    // from GetMessageW / PeekMessageW, valid for the duration of the call.
    let msg = unsafe { &*(msg as *const MSG) };
    if msg.message == WM_CHAR
        && is_down(VK_CONTROL)
        && is_down(VK_MENU)
        && !is_down(VK_RMENU)
        && let Some(c) = char::from_u32(msg.wParam.0 as u32)
        && !c.is_control()
    {
        dropped.borrow_mut().push_back(c.to_string());
    }
    false
}

/// Whether `key` was down when the message being handled was posted.
fn is_down(key: VIRTUAL_KEY) -> bool {
    // SAFETY: GetKeyState only reads this thread's keyboard state.
    unsafe { GetKeyState(i32::from(key.0)) < 0 }
}

/// Puts each dropped character back after the next Ctrl+Alt key press, in
/// order, and takes Ctrl and Alt off that key press. A character without
/// such a key press (e.g. its key has no egui name) goes at the end.
///
/// A character egui-winit did deliver is not added again: one already
/// following its key press (before the next key press), or, without a key
/// press, already in the rest of the frame. Today it never is, but a newer
/// egui-winit may deliver it (see `.github/dependabot.yml`).
pub fn restore(events: &mut Vec<Event>, dropped: impl IntoIterator<Item = String>) {
    let mut from = 0;
    for text in dropped {
        let press = events[from..].iter().position(|e| {
            matches!(e, Event::Key { pressed: true, modifiers, .. }
                if modifiers.ctrl && modifiers.alt)
        });
        match press {
            Some(i) => {
                let i = from + i;
                if let Event::Key { modifiers, .. } = &mut events[i] {
                    *modifiers = Modifiers {
                        alt: false,
                        ctrl: false,
                        command: false,
                        ..*modifiers
                    };
                }
                let delivered = events[i + 1..]
                    .iter()
                    .take_while(|e| !matches!(e, Event::Key { pressed: true, .. }))
                    .position(|e| *e == Event::Text(text.clone()));
                match delivered {
                    Some(j) => from = i + 1 + j + 1,
                    None => {
                        events.insert(i + 1, Event::Text(text));
                        from = i + 2;
                    }
                }
            }
            None => {
                let delivered = events[from..]
                    .iter()
                    .position(|e| *e == Event::Text(text.clone()));
                match delivered {
                    Some(j) => from += j + 1,
                    None => {
                        events.push(Event::Text(text));
                        from = events.len();
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use eframe::egui::{Key, Modifiers};

    use super::*;

    const CTRL_ALT: Modifiers = Modifiers {
        alt: true,
        ctrl: true,
        shift: false,
        mac_cmd: false,
        command: true,
    };

    fn key(key: Key, pressed: bool, modifiers: Modifiers) -> Event {
        Event::Key {
            key,
            physical_key: Some(key),
            pressed,
            repeat: false,
            modifiers,
        }
    }

    fn text(s: &str) -> Event {
        Event::Text(s.to_string())
    }

    fn texts(events: &[Event]) -> String {
        events
            .iter()
            .filter_map(|e| match e {
                Event::Text(t) => Some(t.as_str()),
                _ => None,
            })
            .collect()
    }

    /// SendKeys "iIi" on Turkish Q, several keys in one frame: the i's
    /// come as Ctrl+Alt+ı with their text dropped, the I arrives.
    #[test]
    fn puts_each_character_back_after_its_key_in_order() {
        let mut events = vec![
            key(Key::I, true, CTRL_ALT),
            key(Key::I, false, CTRL_ALT),
            key(Key::I, true, Modifiers::SHIFT),
            text("I"),
            key(Key::I, false, Modifiers::SHIFT),
            key(Key::I, true, CTRL_ALT),
            key(Key::I, false, CTRL_ALT),
        ];
        restore(&mut events, ["i".to_string(), "i".to_string()]);
        assert_eq!(texts(&events), "iIi");
        assert_eq!(events[0], key(Key::I, true, Modifiers::NONE));
        assert_eq!(events[1], text("i"));
        assert_eq!(events[2], key(Key::I, false, CTRL_ALT));
    }

    /// "@" is Ctrl+Alt+Q on Turkish Q: it must type "@", not quit (Ctrl+Q).
    #[test]
    fn ctrl_alt_q_types_at_and_is_no_longer_ctrl_q() {
        let quits = |events: Vec<Event>| {
            let raw = eframe::egui::RawInput {
                events,
                ..Default::default()
            };
            let mut input = eframe::egui::InputState::default().begin_pass(
                raw,
                false,
                1.0,
                eframe::egui::InputOptions::default(),
            );
            let quit = eframe::egui::KeyboardShortcut::new(Modifiers::COMMAND, Key::Q);
            input.consume_shortcut(&quit)
        };
        let mut events = vec![key(Key::Q, true, CTRL_ALT), key(Key::Q, false, CTRL_ALT)];
        // As egui-winit delivers it, the key matches egui's quit shortcut.
        assert!(quits(events.clone()));
        restore(&mut events, ["@".to_string()]);
        assert_eq!(texts(&events), "@");
        assert!(!quits(events));
    }

    /// Nothing was dropped (real AltGr, or any other layout such as US):
    /// the events stay as they are, shortcuts included.
    #[test]
    fn leaves_events_alone_when_nothing_was_dropped() {
        let events = vec![
            key(Key::I, true, Modifiers::NONE),
            text("i"),
            key(Key::Q, true, Modifiers::NONE),
            text("@"),
            key(Key::Z, true, Modifiers::COMMAND),
            key(Key::Q, true, Modifiers::COMMAND),
            key(Key::Enter, true, Modifiers::COMMAND),
        ];
        let mut restored = events.clone();
        restore(&mut restored, []);
        assert_eq!(restored, events);
    }

    #[test]
    fn a_character_without_a_key_press_goes_at_the_end() {
        let mut events = vec![key(Key::A, true, Modifiers::NONE), text("a")];
        restore(&mut events, ["€".to_string()]);
        assert_eq!(texts(&events), "a€");
    }

    /// A later egui-winit that delivers the text itself: nothing doubles,
    /// and the key still loses Ctrl and Alt.
    #[test]
    fn text_already_delivered_is_not_doubled() {
        // After its key press.
        let mut events = vec![
            key(Key::I, true, CTRL_ALT),
            text("i"),
            key(Key::I, false, CTRL_ALT),
            key(Key::Q, true, CTRL_ALT),
            text("@"),
            key(Key::Q, false, CTRL_ALT),
        ];
        restore(&mut events, ["i".to_string(), "@".to_string()]);
        assert_eq!(texts(&events), "i@");
        assert_eq!(events[0], key(Key::I, true, Modifiers::NONE));
        assert_eq!(events[3], key(Key::Q, true, Modifiers::NONE));
        // The same character typed normally before does not count.
        let mut events = vec![
            key(Key::I, true, Modifiers::NONE),
            text("i"),
            key(Key::I, true, CTRL_ALT),
            key(Key::I, false, CTRL_ALT),
        ];
        restore(&mut events, ["i".to_string()]);
        assert_eq!(texts(&events), "ii");
        // Without a key press: already in the frame.
        let mut events = vec![key(Key::A, true, Modifiers::NONE), text("€")];
        restore(&mut events, ["€".to_string()]);
        assert_eq!(texts(&events), "€");
    }
}
