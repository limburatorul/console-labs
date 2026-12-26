//! The program's own question, in the theme's colours, in place of Windows' boxes: the words are a static
//! control and the choices are buttons, so Tab, Enter, Esc and screen readers work as anywhere.

use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use alacritty_terminal::vte::ansi::Rgb;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::*;
use windows::Win32::UI::Accessibility::{NotificationKind_Other, NotificationProcessing_ImportantMostRecent, UiaHostProviderFromHwnd, UiaRaiseNotificationEvent};
use windows::Win32::UI::Controls::{DRAWITEMSTRUCT, ODS_FOCUS, ODS_SELECTED};
use windows::Win32::UI::HiDpi::{GetDpiForSystem, GetDpiForWindow};
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, GetCapture, ReleaseCapture, SetCapture, SetFocus};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BSTR, HSTRING, PCSTR, w};

use crate::config::Theme;

/// The first button's id; Windows keeps the small numbers for its own.
const FIRST: usize = 100;

// One window at a time asks for these: each message of it sets what is read right after.
static PAINT: [AtomicUsize; 4] = [const { AtomicUsize::new(0) }; 4];
const BACK: usize = 0;
const INK: usize = 1;
const ACCENT: usize = 2;
const DEFAULT: usize = 3;

thread_local! {
    /// Where in the window the mouse took hold of it.
    static GRAB: std::cell::Cell<(i32, i32)> = const { std::cell::Cell::new((0, 0)) };
}

/// A window of `size` put at `at`, kept inside the screen's work area.
fn within((x, y): (i32, i32), (w, h): (i32, i32), work: RECT) -> (i32, i32) {
    (x.min(work.right - w).max(work.left), y.min(work.bottom - h).max(work.top))
}

/// What the person picked, kept in the window itself: the button's place plus one, or `NONE`.
const NONE: isize = -1;

pub fn is_dark(theme: &Theme) -> bool {
    let b = theme.background;
    (b.r as u32 * 3 + b.g as u32 * 6 + b.b as u32) < 1280
}

/// Windows' own menus in the theme's light or dark. By ordinal, since Windows 10 1903; absent, nothing happens.
pub fn dark_menus(dark: bool) {
    unsafe {
        let Ok(uxtheme) = LoadLibraryExW(w!("uxtheme.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32) else { return };
        if let Some(prefer) = GetProcAddress(uxtheme, PCSTR(135 as _)) {
            let prefer: unsafe extern "system" fn(i32) -> i32 = std::mem::transmute(prefer);
            prefer(if dark { 2 } else { 3 }); // ForceDark, ForceLight
        }
        if let Some(flush) = GetProcAddress(uxtheme, PCSTR(136 as _)) {
            flush();
        }
    }
}

fn mix(a: Rgb, b: Rgb, much: f32) -> COLORREF {
    let part = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * much) as u32;
    COLORREF(part(a.r, b.r) | part(a.g, b.g) << 8 | part(a.b, b.b) << 16)
}

/// Asks, over `owner`: the place of the button pressed, none for Esc or closing. Enter presses `default`.
pub fn ask(owner: HWND, theme: &Theme, text: &str, buttons: &[&str], default: usize) -> Option<usize> {
    let owner = Some(owner).filter(|o| unsafe { IsWindowVisible(*o).as_bool() && !IsIconic(*o).as_bool() });
    let scale = unsafe { owner.map_or_else(|| GetDpiForSystem(), |o| GetDpiForWindow(o)) } as f32 / 96.0;
    let window = open(owner, theme, scale, "Console Labs", text, buttons, default, |w, h| {
        let mut around = RECT::default();
        unsafe {
            if owner.is_none_or(|o| GetWindowRect(o, &mut around).is_err()) {
                let _ = SystemParametersInfoW(SPI_GETWORKAREA, 0, Some(&mut around as *mut _ as _), Default::default());
            }
        }
        ((around.left + around.right - w) / 2, (around.top + around.bottom - h) / 2)
    })?;
    unsafe {
        if let Some(owner) = owner { let _ = EnableWindow(owner, false); }
        let _ = ShowWindow(window, SW_SHOW);
        let _ = SetForegroundWindow(window);
        if let Ok(button) = GetDlgItem(Some(window), (FIRST + default) as i32) { let _ = SetFocus(Some(button)); }
    }
    let picked = run(window);
    unsafe {
        // before it goes, or another program's window comes to the front
        if let Some(owner) = owner { let _ = EnableWindow(owner, true); }
        let _ = DestroyWindow(window);
    }
    picked
}

/// Said to screen readers, as what appears takes no focus.
pub fn say(window: HWND, text: &str) {
    unsafe {
        if let Ok(provider) = UiaHostProviderFromHwnd(window) {
            let _ = UiaRaiseNotificationEvent(&provider, NotificationKind_Other, NotificationProcessing_ImportantMostRecent, &BSTR::from(text), &BSTR::from("ConsoleLabsNotice"));
        }
    }
}

/// The window and its controls made and laid out, not yet shown; `place` puts one `w` by `h` pixels.
#[allow(clippy::too_many_arguments)]
fn open(owner: Option<HWND>, theme: &Theme, scale: f32, heading: &str, text: &str, buttons: &[&str], default: usize, place: impl FnOnce(i32, i32) -> (i32, i32)) -> Option<HWND> {
    let px = |v: f32| (v * scale).round() as i32;
    PAINT[BACK].store(mix(theme.background, theme.background, 0.0).0 as usize, Relaxed);
    PAINT[INK].store(mix(theme.foreground, theme.foreground, 0.0).0 as usize, Relaxed);
    PAINT[ACCENT].store((theme.cursor.r as usize) | (theme.cursor.g as usize) << 8 | (theme.cursor.b as usize) << 16, Relaxed);
    PAINT[DEFAULT].store(default, Relaxed);
    unsafe {
        let instance = GetModuleHandleW(None).ok()?;
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(dialog_proc),
            hInstance: instance.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: w!("ConsoleLabsDialog"),
            ..Default::default()
        });
        let window = CreateWindowExW(WS_EX_CONTROLPARENT, w!("ConsoleLabsDialog"), w!("Console Labs"), WS_POPUP, 0, 0, 0, 0, owner, None, Some(instance.into()), None).ok()?;
        let round = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(window, DWMWA_WINDOW_CORNER_PREFERENCE, &round as *const _ as _, 4);
        let dark = windows::core::BOOL::from(is_dark(theme));
        let _ = DwmSetWindowAttribute(window, DWMWA_USE_IMMERSIVE_DARK_MODE, &dark as *const _ as _, 4);
        // ponytail: two fonts live as long as the program, one pair for each window opened
        let font = |size: f32, weight| CreateFontW(-px(size), 0, 0, 0, weight, 0, 0, 0, DEFAULT_CHARSET, Default::default(), Default::default(), CLEARTYPE_QUALITY, 0, w!("Segoe UI"));
        let (body, bold) = (font(14.0, 400), font(16.0, 600));
        let (width, pad) = (px(420.0), px(20.0));
        let inner = width - 2 * pad;
        let mut y = pad;
        let dc = GetDC(Some(window));
        let mut words = |text: &str, font: HFONT| {
            if text.is_empty() { return }
            let old = SelectObject(dc, font.into());
            let mut wide: Vec<u16> = text.encode_utf16().collect();
            let mut area = RECT { right: inner, ..Default::default() };
            DrawTextW(dc, &mut wide, &mut area, DT_CALCRECT | DT_WORDBREAK | DT_EDITCONTROL | DT_NOPREFIX);
            SelectObject(dc, old);
            const SS_EDITCONTROL_NOPREFIX: u32 = 0x2000 | 0x80;
            if let Ok(label) = CreateWindowExW(WINDOW_EX_STYLE(0), w!("STATIC"), &HSTRING::from(text), WS_CHILD | WS_VISIBLE | WINDOW_STYLE(SS_EDITCONTROL_NOPREFIX), pad, y, inner, area.bottom, Some(window), None, Some(instance.into()), None) {
                SendMessageW(label, WM_SETFONT, Some(WPARAM(font.0 as usize)), None);
            }
            y += area.bottom + px(12.0);
        };
        words(heading, bold);
        words(text, body);
        ReleaseDC(Some(window), dc);
        y += px(6.0);
        // side by side on the right
        let dc = GetDC(Some(window));
        let old = SelectObject(dc, body.into());
        let widths: Vec<i32> = buttons.iter().map(|text| {
            let mut size = SIZE::default();
            let _ = GetTextExtentPoint32W(dc, &text.encode_utf16().collect::<Vec<u16>>(), &mut size);
            (size.cx + px(32.0)).max(px(90.0))
        }).collect();
        SelectObject(dc, old);
        ReleaseDC(Some(window), dc);
        let mut x = width - pad - widths.iter().sum::<i32>() - px(8.0) * (widths.len() as i32 - 1);
        for (i, (text, wide)) in buttons.iter().zip(&widths).enumerate() {
            let style = WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_OWNERDRAW as u32);
            let button = CreateWindowExW(WINDOW_EX_STYLE(0), w!("BUTTON"), &HSTRING::from(*text), style, x, y, *wide, px(32.0), Some(window), Some(HMENU((FIRST + i) as _)), Some(instance.into()), None).ok()?;
            SendMessageW(button, WM_SETFONT, Some(WPARAM(body.0 as usize)), None);
            x += wide + px(8.0);
        }
        let height = y + px(32.0) + pad;
        let (left, top) = place(width, height);
        let _ = SetWindowPos(window, None, left, top, width, height, SWP_NOZORDER | SWP_NOACTIVATE);
        Some(window)
    }
}

/// The window's own messages until a choice is made.
fn run(window: HWND) -> Option<usize> {
    let picked = || unsafe { GetPropW(window, w!("picked")) }.0 as isize;
    let mut message = MSG::default();
    unsafe {
        while picked() == 0 && IsWindow(Some(window)).as_bool() {
            if !GetMessageW(&mut message, None, 0, 0).as_bool() {
                // the program is closing: its own loop is to hear it too
                PostQuitMessage(message.wParam.0 as i32);
                break;
            }
            if !IsDialogMessageW(window, &message).as_bool() {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
    }
    usize::try_from(picked() - 1).ok()
}

fn finish(window: HWND, picked: isize) {
    unsafe {
        let _ = SetPropW(window, w!("picked"), Some(HANDLE(picked as _)));
        let _ = PostMessageW(Some(window), WM_NULL, WPARAM(0), LPARAM(0));
    }
}

fn colour(which: usize) -> COLORREF {
    COLORREF(PAINT[which].load(Relaxed) as u32)
}

/// A colour between the background and the accent.
fn shade(much: f32) -> COLORREF {
    let rgb = |c: COLORREF| Rgb { r: c.0 as u8, g: (c.0 >> 8) as u8, b: (c.0 >> 16) as u8 };
    mix(rgb(colour(BACK)), rgb(colour(ACCENT)), much)
}

unsafe fn fill(dc: HDC, area: &RECT, colour: COLORREF) {
    unsafe {
        let brush = CreateSolidBrush(colour);
        FillRect(dc, area, brush);
        let _ = DeleteObject(brush.into());
    }
}

extern "system" fn dialog_proc(window: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_ERASEBKGND => {
                let mut area = RECT::default();
                let _ = GetClientRect(window, &mut area);
                fill(HDC(wp.0 as _), &area, colour(BACK));
                LRESULT(1)
            }
            WM_CTLCOLORSTATIC => {
                let dc = HDC(wp.0 as _);
                SetTextColor(dc, colour(INK));
                SetBkColor(dc, colour(BACK));
                SetDCBrushColor(dc, colour(BACK));
                LRESULT(GetStockObject(DC_BRUSH).0 as isize)
            }
            // the buttons, square like the title bar's
            WM_DRAWITEM => {
                let item = &*(lp.0 as *const DRAWITEMSTRUCT);
                let main = item.CtlID as usize == FIRST + PAINT[DEFAULT].load(Relaxed);
                let down = item.itemState.0 & ODS_SELECTED.0 != 0;
                fill(item.hDC, &item.rcItem, shade(if down { 0.65 } else if main { 0.45 } else { 0.18 }));
                if item.itemState.0 & ODS_FOCUS.0 != 0 {
                    let brush = CreateSolidBrush(colour(INK));
                    FrameRect(item.hDC, &item.rcItem, brush);
                    let _ = DeleteObject(brush.into());
                }
                let mut text = [0u16; 64];
                let len = GetWindowTextW(item.hwndItem, &mut text) as usize;
                SetBkMode(item.hDC, TRANSPARENT);
                SetTextColor(item.hDC, colour(INK));
                let mut area = item.rcItem;
                DrawTextW(item.hDC, &mut text[..len], &mut area, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
                LRESULT(1)
            }
            // Enter presses the button with the focus, or the default one
            m if m == WM_USER => {
                let focus = windows::Win32::UI::Input::KeyboardAndMouse::GetFocus();
                let id = match GetDlgCtrlID(focus) as usize {
                    id if id >= FIRST => id,
                    _ => FIRST + PAINT[DEFAULT].load(Relaxed),
                };
                const DC_HASDEFID: usize = 0x534B;
                LRESULT((DC_HASDEFID << 16 | id) as isize)
            }
            WM_COMMAND => {
                let id = wp.0 & 0xffff;
                if id >= FIRST { finish(window, (id - FIRST) as isize + 1) } else if id == IDCANCEL.0 as usize { finish(window, NONE) }
                LRESULT(0)
            }
            WM_CLOSE => { finish(window, NONE); LRESULT(0) }
            WM_MOUSEACTIVATE if GetWindowLongW(window, GWL_EXSTYLE) as u32 & WS_EX_NOACTIVATE.0 != 0 => LRESULT(MA_NOACTIVATE as isize),
            // dragged by hand by any empty part, within the screen; it has no title bar
            WM_LBUTTONDOWN => {
                GRAB.set((lp.0 as i16 as i32, (lp.0 >> 16) as i16 as i32));
                SetCapture(window);
                LRESULT(0)
            }
            WM_MOUSEMOVE if GetCapture() == window => {
                let (mut at, mut area) = (POINT::default(), RECT::default());
                let _ = GetCursorPos(&mut at);
                let _ = GetWindowRect(window, &mut area);
                let mut screen = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
                let _ = GetMonitorInfoW(MonitorFromPoint(at, MONITOR_DEFAULTTONEAREST), &mut screen);
                let (grab, size) = (GRAB.get(), (area.right - area.left, area.bottom - area.top));
                let (x, y) = within((at.x - grab.0, at.y - grab.1), size, screen.rcWork);
                let _ = SetWindowPos(window, None, x, y, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                let _ = ReleaseCapture();
                LRESULT(0)
            }
            WM_DESTROY => {
                let _ = RemovePropW(window, w!("picked"));
                LRESULT(0)
            }
            _ => DefWindowProcW(window, msg, wp, lp),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Storage::Xps::{PRINT_WINDOW_FLAGS, PrintWindow};
    use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext};

    fn shot(path: &std::path::Path, theme: &Theme, heading: &str, text: &str, buttons: &[&str], default: usize) {
        let window = open(None, theme, 1.5, heading, text, buttons, default, |_, _| (-12000, -12000)).unwrap();
        unsafe {
            let _ = ShowWindow(window, SW_SHOWNOACTIVATE);
            if let Ok(button) = GetDlgItem(Some(window), (FIRST + default) as i32) { let _ = SetFocus(Some(button)); }
            let mut area = RECT::default();
            GetWindowRect(window, &mut area).unwrap();
            let (w, h) = (area.right - area.left, area.bottom - area.top);
            let header = BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: h, biPlanes: 1, biBitCount: 32, ..Default::default() };
            let info = BITMAPINFO { bmiHeader: header, ..Default::default() };
            let dc = CreateCompatibleDC(None);
            let mut bits = std::ptr::null_mut();
            let bitmap = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0).unwrap();
            SelectObject(dc, bitmap.into());
            // a window DWM has not composed yet comes out pure black: taken again
            let mut message = MSG::default();
            let mut pixels: &[u8] = &[];
            for _ in 0..50 {
                let _ = RedrawWindow(Some(window), None, None, RDW_ERASE | RDW_INVALIDATE | RDW_ALLCHILDREN | RDW_UPDATENOW);
                while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() { DispatchMessageW(&message); }
                let _ = DwmFlush();
                std::thread::sleep(std::time::Duration::from_millis(100));
                assert!(PrintWindow(window, dc, PRINT_WINDOW_FLAGS(2)).as_bool());
                pixels = std::slice::from_raw_parts(bits.cast::<u8>(), (w * h * 4) as usize);
                if pixels[pixels.len() / 2..].chunks(4).take(8).any(|p| p[..3] != [0, 0, 0]) { break }
            }
            let mut file = b"BM".to_vec();
            file.extend((54 + pixels.len() as u32).to_le_bytes());
            file.extend([0; 4]);
            file.extend(54u32.to_le_bytes());
            file.extend(std::slice::from_raw_parts((&raw const header).cast::<u8>(), 40));
            file.extend(pixels);
            std::fs::write(path, file).unwrap();
            let _ = DeleteObject(bitmap.into());
            let _ = DeleteDC(dc);
            let _ = DestroyWindow(window);
        }
    }

    #[test]
    fn a_dragged_window_stays_on_the_screen() {
        let work = RECT { left: 0, top: 0, right: 1000, bottom: 800 };
        assert_eq!(within((-50, 900), (300, 100), work), (0, 700));
        assert_eq!(within((400, 300), (300, 100), work), (400, 300));
    }

    /// `CONSOLELABS_SHOTS=<folder> cargo test shots -- --ignored`
    #[test]
    #[ignore = "draws windows off screen, for pictures"]
    fn shots() {
        let folder = std::path::PathBuf::from(std::env::var("CONSOLELABS_SHOTS").unwrap());
        let _ = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        for (name, theme) in [("dark", Theme::parse("")), ("light", Theme::parse("background = #ffffff\nforeground = #1f2328\ncursor = #0969da"))] {
            let take = |what: &str, heading: &str, text: &str, buttons: &[&str], default: usize| {
                shot(&folder.join(format!("{what}-{name}.bmp")), &theme, heading, text, buttons, default)
            };
            take("update-question", "Console Labs", "Install Console Labs 1.0.4? You have 1.0.3.\n\nEvery Console Labs window closes, with the programs running in it, and a new one opens.", &["OK", "Cancel"], 1);
            take("paste-question", "Console Labs", "Paste 12 lines? The shell runs each one as it arrives.", &["OK", "Cancel"], 0);
            take("error", "Console Labs", r"C:\Users\Someone\AppData\Roaming\ProtagonistLabs\Console Labs\theme.conf could not be written: Access is denied. (os error 5)", &["OK"], 0);
        }
    }
}
