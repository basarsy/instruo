//! Screenshots (GDI) and top-level window information.

use std::{ffi::c_void, mem::size_of, path::Path};

use anyhow::{Context, Result, bail};
use image::RgbaImage;
use instruo_core::{Point, Rect, WindowInfo};
use windows::{
    Win32::{
        Foundation::{CloseHandle, HWND, POINT, RECT},
        Graphics::{
            Dwm::{DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute},
            Gdi::*,
        },
        System::Threading::{
            OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
            QueryFullProcessImageNameW,
        },
        UI::WindowsAndMessaging::{
            GA_ROOT, GA_ROOTOWNER, GetAncestor, GetWindowRect, GetWindowTextW,
            GetWindowThreadProcessId, WindowFromPoint,
        },
    },
    core::PWSTR,
};

pub struct Capture {
    pub image: RgbaImage,
    /// Screen coordinates of the image's top-left pixel.
    pub origin: Point,
}

/// Captures the full monitor containing `pt`.
pub fn capture_monitor_at(pt: Point) -> Result<Capture> {
    // SAFETY: every GDI object created here is released by `GdiGuard`
    // (including on early return); buffers are sized from the monitor rect.
    unsafe {
        let mon = MonitorFromPoint(POINT { x: pt.x, y: pt.y }, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(mon, &mut mi).as_bool() {
            bail!("GetMonitorInfoW failed");
        }
        let r = mi.rcMonitor;
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        if w <= 0 || h <= 0 {
            bail!("empty monitor rect");
        }

        let screen = GetDC(None);
        let mem = CreateCompatibleDC(Some(screen));
        let bmp = CreateCompatibleBitmap(screen, w, h);
        let guard = GdiGuard { screen, mem, bmp };
        if mem.is_invalid() || bmp.is_invalid() {
            bail!("could not allocate GDI bitmap");
        }

        let old = SelectObject(mem, bmp.into());
        let blt = BitBlt(
            mem,
            0,
            0,
            w,
            h,
            Some(screen),
            r.left,
            r.top,
            SRCCOPY | CAPTUREBLT,
        );
        SelectObject(mem, old);
        blt.context("BitBlt")?;

        let mut bi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h, // top-down rows
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut buf = vec![0u8; w as usize * h as usize * 4];
        let lines = GetDIBits(
            mem,
            bmp,
            0,
            h as u32,
            Some(buf.as_mut_ptr().cast::<c_void>()),
            &mut bi,
            DIB_RGB_COLORS,
        );
        drop(guard);
        if lines != h {
            bail!("GetDIBits copied {lines} of {h} lines");
        }

        // BGRA -> RGBA, force opaque (GDI leaves alpha undefined).
        for px in buf.as_chunks_mut::<4>().0 {
            px.swap(0, 2);
            px[3] = 255;
        }
        let image = RgbaImage::from_raw(w as u32, h as u32, buf).context("image buffer size")?;
        Ok(Capture {
            image,
            origin: Point {
                x: r.left,
                y: r.top,
            },
        })
    }
}

struct GdiGuard {
    screen: HDC,
    mem: HDC,
    bmp: HBITMAP,
}

impl Drop for GdiGuard {
    fn drop(&mut self) {
        // SAFETY: releasing handles created in `capture_monitor_at`.
        unsafe {
            if !self.bmp.is_invalid() {
                let _ = DeleteObject(self.bmp.into());
            }
            if !self.mem.is_invalid() {
                let _ = DeleteDC(self.mem);
            }
            ReleaseDC(None, self.screen);
        }
    }
}

/// Fast compression: a 4K frame must not block the worker for long.
pub fn save_png(image: &RgbaImage, path: &Path) -> Result<()> {
    use image::codecs::png::{CompressionType, FilterType, PngEncoder};
    let file =
        std::fs::File::create(path).with_context(|| format!("creating {}", path.display()))?;
    let enc = PngEncoder::new_with_quality(
        std::io::BufWriter::new(file),
        CompressionType::Fast,
        FilterType::Adaptive,
    );
    image
        .write_with_encoder(enc)
        .with_context(|| format!("writing {}", path.display()))
}

/// Top-level window under a screen point.
pub fn root_window_at(pt: Point) -> Option<HWND> {
    // SAFETY: pure queries.
    unsafe {
        let hwnd = WindowFromPoint(POINT { x: pt.x, y: pt.y });
        if hwnd.is_invalid() {
            return None;
        }
        let root = GetAncestor(hwnd, GA_ROOT);
        Some(if root.is_invalid() { hwnd } else { root })
    }
}

/// The innermost window under a screen point (for a browser, the page's own
/// window rather than the frame around it), with its rectangle.
pub fn child_window_at(pt: Point) -> Option<(HWND, Rect)> {
    // SAFETY: pure queries; out-pointer sized to RECT.
    unsafe {
        let hwnd = WindowFromPoint(POINT { x: pt.x, y: pt.y });
        if hwnd.is_invalid() {
            return None;
        }
        let mut r = RECT::default();
        GetWindowRect(hwnd, &mut r).ok()?;
        let rect = Rect {
            left: r.left,
            top: r.top,
            right: r.right,
            bottom: r.bottom,
        };
        (!rect.is_empty()).then_some((hwnd, rect))
    }
}

/// Windows that belong to the terminal running the recorder; clicks on them
/// are not part of the procedure. Covers classic conhost (the console window
/// itself) and Windows Terminal (which owns the pseudo console window).
pub fn own_console_windows() -> Vec<HWND> {
    // SAFETY: pure queries.
    unsafe {
        let console = windows::Win32::System::Console::GetConsoleWindow();
        if console.is_invalid() {
            return Vec::new();
        }
        let mut v = vec![console];
        let owner = GetAncestor(console, GA_ROOTOWNER);
        if !owner.is_invalid() && owner != console {
            v.push(owner);
        }
        v
    }
}

pub fn process_id(hwnd: HWND) -> u32 {
    let mut pid = 0u32;
    // SAFETY: valid out-pointer.
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    pid
}

pub fn window_info(hwnd: HWND) -> WindowInfo {
    WindowInfo {
        title: window_title(hwnd),
        process: process_name(process_id(hwnd)),
        bounds: window_bounds(hwnd),
    }
}

fn window_title(hwnd: HWND) -> String {
    let mut buf = [0u16; 512];
    // SAFETY: buffer slice is valid for writes.
    let n = unsafe { GetWindowTextW(hwnd, &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

fn process_name(pid: u32) -> String {
    if pid == 0 {
        return String::new();
    }
    // SAFETY: handle is closed before returning; buffer length is passed in.
    unsafe {
        let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return String::new();
        };
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok =
            QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len);
        let _ = CloseHandle(h);
        if ok.is_err() {
            return String::new();
        }
        let full = String::from_utf16_lossy(&buf[..len as usize]);
        full.rsplit(['\\', '/'])
            .next()
            .unwrap_or_default()
            .to_string()
    }
}

/// Visible window frame (excludes the invisible resize borders that
/// `GetWindowRect` includes on Windows 10+).
fn window_bounds(hwnd: HWND) -> Option<Rect> {
    let mut r = RECT::default();
    // SAFETY: out-pointer sized to RECT.
    let ok = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&mut r as *mut RECT).cast(),
            size_of::<RECT>() as u32,
        )
        .is_ok()
            || GetWindowRect(hwnd, &mut r).is_ok()
    };
    let rect = Rect {
        left: r.left,
        top: r.top,
        right: r.right,
        bottom: r.bottom,
    };
    (ok && !rect.is_empty()).then_some(rect)
}
