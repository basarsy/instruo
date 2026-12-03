//! Low-level mouse hook + stop hotkey, running on a dedicated thread with
//! its own message loop (WH_MOUSE_LL only fires while the installing thread
//! pumps messages).

use std::{
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering},
        mpsc::{self, Sender},
    },
    thread::{self, JoinHandle},
    time::Instant,
};

use anyhow::{Context, Result, anyhow, bail};
use instruo_core::{MouseButton, Point};
use windows::Win32::{
    Foundation::{LPARAM, LRESULT, WPARAM},
    System::{LibraryLoader::GetModuleHandleW, Threading::GetCurrentThreadId},
    UI::{
        Input::KeyboardAndMouse::{
            MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, RegisterHotKey, UnregisterHotKey, VK_F9,
        },
        WindowsAndMessaging::{
            CallNextHookEx, GetMessageW, HC_ACTION, MSG, MSLLHOOKSTRUCT, PM_NOREMOVE, PeekMessageW,
            PostThreadMessageW, SetWindowsHookExW, UnhookWindowsHookEx, WH_MOUSE_LL, WM_HOTKEY,
            WM_LBUTTONDOWN, WM_MBUTTONDOWN, WM_QUIT, WM_RBUTTONDOWN,
        },
    },
};

#[derive(Debug, Clone, Copy)]
pub enum HookEvent {
    ButtonDown {
        button: MouseButton,
        pt: Point,
        at: Instant,
        /// This press's [`clicks`] number.
        seq: u64,
    },
    StopHotkey,
}

/// Mouse button presses seen by the hook so far.
static CLICKS: AtomicU64 = AtomicU64::new(0);

/// Number of the latest mouse button press. Low-level hooks run before the
/// press is delivered to any app, so anything read while this number is
/// unchanged was read before the app reacted to the next press.
pub fn clicks() -> u64 {
    CLICKS.load(Ordering::SeqCst)
}

const HOTKEY_ID: i32 = 0x5050;

/// The hook callback has no user-data pointer, so the sender lives in a
/// static. Only one recording may be active per process.
static SINK: Mutex<Option<Sender<HookEvent>>> = Mutex::new(None);

fn emit(ev: HookEvent) {
    if let Ok(guard) = SINK.lock()
        && let Some(tx) = guard.as_ref()
    {
        let _ = tx.send(ev);
    }
}

unsafe extern "system" fn mouse_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let button = match wparam.0 as u32 {
            WM_LBUTTONDOWN => Some(MouseButton::Left),
            WM_RBUTTONDOWN => Some(MouseButton::Right),
            WM_MBUTTONDOWN => Some(MouseButton::Middle),
            _ => None,
        };
        if let Some(button) = button {
            // SAFETY: for WH_MOUSE_LL with HC_ACTION, lParam points to a
            // valid MSLLHOOKSTRUCT for the duration of the call.
            let info = unsafe { &*(lparam.0 as *const MSLLHOOKSTRUCT) };
            // Injected events are deliberately NOT filtered: they are what
            // automated tests and accessibility tools produce.
            let seq = CLICKS.fetch_add(1, Ordering::SeqCst) + 1;
            emit(HookEvent::ButtonDown {
                seq,
                button,
                pt: Point {
                    x: info.pt.x,
                    y: info.pt.y,
                },
                at: Instant::now(),
            });
        }
    }
    // SAFETY: plain pass-through to the next hook in the chain.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

/// Owns the hook thread; dropping it unhooks and joins.
pub struct InputHook {
    thread_id: u32,
    handle: Option<JoinHandle<()>>,
    pub hotkey_registered: bool,
}

impl InputHook {
    pub fn start(tx: Sender<HookEvent>) -> Result<Self> {
        {
            let mut sink = SINK.lock().map_err(|_| anyhow!("hook state poisoned"))?;
            if sink.is_some() {
                bail!("a recording is already in progress in this process");
            }
            *sink = Some(tx.clone());
        }

        let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<(u32, bool)>>(1);
        let handle = thread::Builder::new()
            .name("instruo-input-hook".into())
            .spawn(move || hook_thread(tx, ready_tx))
            .context("spawning hook thread")?;

        match ready_rx.recv() {
            Ok(Ok((thread_id, hotkey_registered))) => Ok(Self {
                thread_id,
                handle: Some(handle),
                hotkey_registered,
            }),
            Ok(Err(e)) => {
                let _ = handle.join();
                clear_sink();
                Err(e)
            }
            Err(_) => {
                let _ = handle.join();
                clear_sink();
                bail!("hook thread exited during startup")
            }
        }
    }
}

impl InputHook {
    /// False if the hook thread exited on its own (message loop error or
    /// panic). The worker cannot see this through the channel because the
    /// static sink keeps a sender alive.
    pub fn is_alive(&self) -> bool {
        self.handle.as_ref().is_some_and(|h| !h.is_finished())
    }
}

impl Drop for InputHook {
    fn drop(&mut self) {
        // SAFETY: posting WM_QUIT to a thread we own; failure only means the
        // thread already exited.
        unsafe {
            let _ = PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
        }
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
        clear_sink();
    }
}

fn clear_sink() {
    if let Ok(mut s) = SINK.lock() {
        *s = None;
    }
}

fn hook_thread(tx: Sender<HookEvent>, ready: mpsc::SyncSender<Result<(u32, bool)>>) {
    // SAFETY: standard Win32 hook/message-loop setup on this thread; all
    // handles are released before the function returns.
    unsafe {
        let mut msg = MSG::default();
        // Force creation of this thread's message queue so PostThreadMessage
        // from Drop cannot race ahead of it.
        let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
        let thread_id = GetCurrentThreadId();

        let module = match GetModuleHandleW(None) {
            Ok(m) => m,
            Err(e) => {
                let _ = ready.send(Err(anyhow!(e).context("GetModuleHandleW")));
                return;
            }
        };
        let hook = match SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_proc), Some(module.into()), 0) {
            Ok(h) => h,
            Err(e) => {
                let _ = ready.send(Err(anyhow!(e).context("installing mouse hook")));
                return;
            }
        };
        let hotkey_registered = RegisterHotKey(
            None,
            HOTKEY_ID,
            MOD_CONTROL | MOD_SHIFT | MOD_NOREPEAT,
            VK_F9.0 as u32,
        )
        .is_ok();
        let _ = ready.send(Ok((thread_id, hotkey_registered)));

        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            if msg.message == WM_HOTKEY && msg.wParam.0 as i32 == HOTKEY_ID {
                let _ = tx.send(HookEvent::StopHotkey);
            }
        }

        if hotkey_registered {
            let _ = UnregisterHotKey(None, HOTKEY_ID);
        }
        let _ = UnhookWindowsHookEx(hook);
    }
}
