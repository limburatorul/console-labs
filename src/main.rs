//! A small native terminal for Windows 11: tabs, PowerShell, blur behind the text, a theme file, SSH hosts in a menu.
#![windows_subsystem = "windows"]

mod blocks;
mod cmd;
mod config;
mod dialog;
mod draw;
mod handoff;
mod keys;
mod layout;
mod update;

use std::borrow::Cow;
use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use alacritty_terminal::event::{Event, EventListener, OnResize, WindowSize};
use alacritty_terminal::event_loop::{EventLoop, EventLoopSender, Msg};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::{Config, Term, TermMode, viewport_to_point};
use alacritty_terminal::tty;
use alacritty_terminal::vte::ansi::{CursorShape, CursorStyle};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::{ClientToScreen, GetMonitorInfoW, InvalidateRect, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint, ScreenToClient, ValidateRect};
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::Console::SetConsoleCtrlHandler;
use windows::Win32::System::DataExchange::*;
use windows::Win32::System::LibraryLoader::*;
use windows::Win32::System::Memory::*;
use windows::Win32::System::Ole::CF_UNICODETEXT;
use windows::Win32::System::Registry::*;
use windows::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows::Win32::System::Threading::{INFINITE, WaitForSingleObject};
use windows::Win32::UI::Controls::{MARGINS, WM_MOUSELEAVE};
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PCWSTR, Result, w};

use config::Theme;
use draw::{BAR, Bar, Gfx, Zone};
use keys::Mods;
use layout::{Line, Node, Rect};

/// News from the other threads, handed to the window's.
enum News {
    /// From the pane with this number.
    Term(usize, Event),
    Theme(Theme),
    /// A version newer than this one is downloaded and waits.
    Update(update::Release),
    /// "Later" was pressed in the bar along the bottom.
    Later,
    /// The update did not go through, and why.
    NotUpdated(String),
}

static NEWS: Mutex<Vec<News>> = Mutex::new(Vec::new());
const WM_NEWS: u32 = WM_APP;

/// Starts the program as the one terminal that drops down on the shortcut, wherever the user is.
const DROP: &str = "--drop-down";
/// The name of the hidden window that gets the shortcut; whether it exists tells whether the drop-down is on.
const LISTENER: PCWSTR = w!("Console Labs drop-down");
/// To the listener: the user turned the drop-down off.
const WM_OFF: u32 = WM_APP + 1;

fn tell(hwnd: isize, news: News) {
    NEWS.lock().unwrap().push(news);
    let _ = unsafe { PostMessageW(Some(HWND(hwnd as _)), WM_NEWS, WPARAM(0), LPARAM(0)) };
}

/// Asks for a frame. Windows sends one WM_PAINT for any number of these, after the waiting input, so neither fast
/// typing nor a flood of output waits for the screen.
fn redraw(hwnd: HWND) {
    let _ = unsafe { InvalidateRect(Some(hwnd), None, false) };
}

/// The number of the tab on show: output in the others needs no frame.
static SHOWN: AtomicUsize = AtomicUsize::new(0);

/// The engine's way to reach the window: the window, the tab's number and the pane's.
#[derive(Clone)]
struct Proxy(isize, usize, usize);

impl EventListener for Proxy {
    fn send_event(&self, event: Event) {
        match event {
            Event::Wakeup => if SHOWN.load(Relaxed) == self.1 { redraw(HWND(self.0 as _)) },
            Event::MouseCursorDirty | Event::CursorBlinkingChange | Event::Bell => {}
            other => tell(self.0, News::Term(self.2, other)),
        }
    }
}

struct Size(usize, usize);

impl Dimensions for Size {
    fn total_lines(&self) -> usize { self.1 }
    fn screen_lines(&self) -> usize { self.1 }
    fn columns(&self) -> usize { self.0 }
}

/// A shell and its screen.
struct Pane {
    /// Never used twice.
    id: usize,
    term: Arc<FairMutex<Term<Proxy>>>,
    shell: EventLoopSender,
    title: String,
    rect: Rect,
    grid: (usize, usize),
}

/// One or more panes, side by side or one above the other.
struct Tab {
    /// Its first pane's, so never used twice, unlike the tab's place in the row.
    id: usize,
    /// Never empty: the tab closes with its last pane.
    panes: Vec<Pane>,
    layout: Node,
    lines: Vec<Line>,
    /// The number of the pane that gets the keys.
    focus: usize,
}

impl Tab {
    fn new(pane: Pane) -> Tab {
        Tab { id: pane.id, focus: pane.id, layout: Node::Pane(pane.id), lines: Vec::new(), panes: vec![pane] }
    }

    fn pane(&self) -> &Pane {
        self.panes.iter().find(|p| p.id == self.focus).unwrap_or(&self.panes[0])
    }

    /// The pane at a pixel; the line after a pane counts as its own.
    fn at(&self, (x, y): (i32, i32)) -> Option<&Pane> {
        self.panes.iter().find(|p| x >= p.rect.0 && x <= p.rect.2 && y >= p.rect.1 && y <= p.rect.3)
    }
}

impl Pane {
    /// PowerShell in a folder, or in the user's own.
    fn open(hwnd: HWND, tab: usize, id: usize, rect: Rect, gfx: &Gfx, folder: Option<PathBuf>) -> std::io::Result<Pane> {
        let options = tty::Options {
            shell: Some(tty::Shell::new(system_file("WindowsPowerShell\\v1.0\\powershell.exe"), vec!["-NoLogo".into(), "-NoExit".into(), "-Command".into(), cmd::setup()])),
            escape_args: true,
            working_directory: folder.or_else(std::env::home_dir),
            ..Default::default()
        };
        Pane::start(hwnd, tab, id, rect, gfx, "PowerShell".into(), |size| tty::new(&options, size, 0))
    }

    /// A console that Windows handed over, in the window's first pane.
    fn adopt(hwnd: HWND, rect: Rect, gfx: &Gfx, client: handoff::Client) -> std::io::Result<Pane> {
        let window = hwnd.0 as isize;
        client.on_end(move || tell(window, News::Term(0, Event::Exit)))?;
        Pane::start(hwnd, 0, 0, rect, gfx, short_title(client.title.clone()), |size| {
            let mut pty = client.open();
            pty.on_resize(size);
            Ok(pty)
        })
    }

    fn start<P: tty::EventedPty + OnResize + Send + 'static>(
        hwnd: HWND, tab: usize, id: usize, rect: Rect, gfx: &Gfx, title: String, pty: impl FnOnce(WindowSize) -> std::io::Result<P>,
    ) -> std::io::Result<Pane> {
        let (grid, cell) = (gfx.grid(rect), gfx.cell());
        let proxy = Proxy(hwnd.0 as isize, tab, id);
        let config = Config { default_cursor_style: CursorStyle { shape: CursorShape::Beam, blinking: false }, osc52: alacritty_terminal::term::Osc52::Disabled, ..Default::default() };
        let term = Arc::new(FairMutex::new(Term::new(config, &Size(grid.0, grid.1), proxy.clone())));
        let engine = EventLoop::new(term.clone(), proxy, pty(window_size(grid, cell))?, false, false)?;
        let shell = engine.channel();
        engine.spawn();
        Ok(Pane { id, term, shell, title, rect, grid })
    }

    fn mode(&self) -> TermMode {
        *self.term.lock().mode()
    }

    fn send(&self, text: impl Into<String>) {
        let _ = self.shell.send(Msg::Input(Cow::Owned(text.into().into_bytes())));
    }
}

/// The engine then ends its thread and closes the console, which ends the programs in it.
impl Drop for Pane {
    fn drop(&mut self) {
        let _ = self.shell.send(Msg::Shutdown);
    }
}

struct App {
    hwnd: HWND,
    /// This is the window that drops down.
    drop: bool,
    gfx: Gfx,
    theme: Theme,
    /// Never empty: the window closes with its last tab.
    tabs: Vec<Tab>,
    active: usize,
    next_id: usize,
    focused: bool,
    hot: Option<Zone>,
    /// The part of the title bar the left button went down on; it acts when it comes up there too.
    pressed: Option<Zone>,
    /// The line between panes that follows the mouse, by its place in the tab's lines.
    moving: Option<usize>,
    /// First half of a character outside the BMP: WM_CHAR brings the halves one by one.
    surrogate: Option<u16>,
    /// Time, place and count of the last left click, for double and triple ones.
    click: (i32, (i32, i32), u32),
    selecting: bool,
    wheel: i32,
    update: Option<update::Release>,
    /// The update is being downloaded and installed.
    updating: bool,
    /// "Later": the bar is folded into the title bar's button and the menu.
    later: bool,
    /// Why the last installing did not happen, said in the bar.
    failed: Option<String>,
}

/// What has to wait until the app is no longer borrowed: these run their own message loop or call back into the window.
enum After {
    Nothing,
    Default,
    Menu,
    Paste,
    Update,
    Say(String),
    Show(SHOW_WINDOW_CMD),
    Move(RECT),
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

fn with_app<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|app| app.try_borrow_mut().ok()?.as_mut().map(f))
}

fn main() -> Result<()> {
    unsafe {
        // the engine looks for a conpty.dll by name: only Windows' and the program's own folder may answer
        SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_DEFAULT_DIRS)?;
        // "ignore Ctrl+C" is handed down from whoever started this, and the shells would have it too
        SetConsoleCtrlHandler(None, false)?;
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)?;
        let instance = GetModuleHandleW(None)?;
        let asked = std::env::args_os().nth(1).unwrap_or_default();
        let drop = asked == DROP;
        // nothing but the shortcut until it is first pressed: no window, no shell
        if drop && !wait_for_key()? { return Ok(()) }
        let handed = if asked == handoff::SERVE {
            let Some(client) = handoff::wait()? else { return Ok(()) };
            Some(client)
        } else {
            None
        };
        let show = handed.as_ref().map_or(SW_SHOWDEFAULT, |client| client.show);
        let class = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: instance.into(),
            hCursor: LoadCursorW(None, IDC_IBEAM)?,
            hIcon: LoadIconW(Some(instance.into()), PCWSTR(1 as _))?,
            lpszClassName: w!("ConsoleLabsWindow"),
            ..Default::default()
        };
        RegisterClassW(&class);
        // the drop-down has no taskbar button; without a system menu Windows does not draw a × of its own on it
        let (kind, style) = if drop { (WS_EX_TOOLWINDOW, WS_OVERLAPPEDWINDOW & !WS_SYSMENU) } else { (WINDOW_EX_STYLE(0), WS_OVERLAPPEDWINDOW) };
        let hwnd = CreateWindowExW(
            kind, class.lpszClassName, w!("PowerShell"), style,
            CW_USEDEFAULT, CW_USEDEFAULT, CW_USEDEFAULT, CW_USEDEFAULT, None, None, Some(instance.into()), None,
        )?;

        let theme = Theme::parse(&std::fs::read_to_string(theme_path()).unwrap_or_default());
        let scale = GetDpiForWindow(hwnd) as f32 / 96.0;
        let mut gfx = Gfx::new(hwnd, client(hwnd), scale, &theme)?;
        // room for 120 x 30, or what the screen has
        let mut work = RECT::default();
        SystemParametersInfoW(SPI_GETWORKAREA, 0, Some(&mut work as *mut _ as _), Default::default())?;
        let cell = gfx.cell();
        let width = (120 * cell.0 + (32.0 * scale) as i32).min(work.right - work.left);
        let height = if drop { (work.bottom - work.top) / 2 } else { (30 * cell.1 + ((BAR + 24.0) * scale) as i32).min(work.bottom - work.top) };
        SetWindowPos(hwnd, None, 0, 0, width, height, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED)?;
        backdrop(hwnd, &theme);
        let size = client(hwnd);
        gfx.resize(size)?;

        let first = match handed {
            Some(client) => Pane::adopt(hwnd, gfx.area(size), &gfx, client),
            None => Pane::open(hwnd, 0, 0, gfx.area(size), &gfx, Some(PathBuf::from(&asked)).filter(|folder| folder.is_dir())),
        };
        let first = match first {
            Ok(pane) => Tab::new(pane),
            Err(e) => {
                message(hwnd, &no_shell(e));
                return Ok(());
            }
        };
        let window = hwnd.0 as isize;
        std::thread::spawn(move || watch_theme(window));
        if update::installed() { std::thread::spawn(move || watch_updates(window)); }

        let app = App {
            hwnd, drop, gfx, theme, tabs: vec![first], active: 0, next_id: 1, focused: true, hot: None, pressed: None, moving: None,
            surrogate: None, click: (0, (0, 0), 0), selecting: false, wheel: 0, update: None, updating: false, later: false, failed: None,
        };
        APP.with(|slot| *slot.borrow_mut() = Some(app));
        with_app(App::paint);
        if drop {
            corners(hwnd, DWMWCP_DONOTROUND);
            summon(hwnd);
        } else {
            with_app(|app| app.name_window());
            let _ = ShowWindow(hwnd, show);
            if show == SW_SHOWNORMAL { let _ = SetForegroundWindow(hwnd); }
        }

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            match msg.message {
                WM_HOTKEY => summon(hwnd),
                WM_OFF => settle(hwnd),
                _ => {}
            }
            if matches!(msg.message, WM_KEYDOWN | WM_SYSKEYDOWN) {
                // before TranslateMessage: a key used here must not also type its character
                if let Some(Some(after)) = with_app(|app| app.key(VIRTUAL_KEY(msg.wParam.0 as u16))) {
                    finish(hwnd, after);
                    continue;
                }
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        let again = with_app(|app| {
            app.tabs.clear();
            app.drop
        });
        // the last tab is gone, the shortcut stays: a fresh copy waits for it
        if again == Some(true) && let Some(listener) = listener() {
            DestroyWindow(listener)?;
            start_drop_down()?;
        }
    }
    Ok(())
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        let default = || DefWindowProcW(hwnd, msg, wp, lp);
        match msg {
            // the title bar is drawn here, so the client area reaches the top; the other edges stay Windows' own
            WM_NCCALCSIZE if wp.0 != 0 => {
                let rect = &mut (*(lp.0 as *mut NCCALCSIZE_PARAMS)).rgrc[0];
                let top = rect.top;
                default();
                rect.top = top + if IsZoomed(hwnd).as_bool() { frame(hwnd) } else { 0 };
                LRESULT(0)
            }
            // always "active": Windows turns the blur into a flat colour behind an inactive window
            WM_NCACTIVATE => DefWindowProcW(hwnd, msg, WPARAM(1), LPARAM(-1)),
            WM_NCHITTEST => match default() {
                LRESULT(1) => LRESULT(hit(hwnd, lp) as isize),
                edge => edge,
            },
            // an arrow over the tabs, the text cursor over the text
            WM_SETCURSOR if lp.0 as u16 as u32 == HTCLIENT => {
                let mut p = POINT::default();
                let _ = GetCursorPos(&mut p);
                let _ = ScreenToClient(hwnd, &mut p);
                let line = with_app(|app| app.line_at((p.x, p.y)).map(|i| app.tab().lines[i].down)).flatten();
                let shape = match line {
                    _ if p.y < bar_height(hwnd) => IDC_ARROW,
                    Some(true) => IDC_SIZENS,
                    Some(false) => IDC_SIZEWE,
                    None => IDC_IBEAM,
                };
                SetCursor(LoadCursorW(None, shape).ok());
                LRESULT(1)
            }
            WM_NCLBUTTONDOWN | WM_NCLBUTTONDBLCLK if button(wp.0 as u32).is_some() => LRESULT(0),
            // Alt pressed alone would open an invisible menu and swallow the next key
            WM_SYSCOMMAND if wp.0 & 0xfff0 == SC_KEYMENU as usize && lp.0 == 0 => LRESULT(0),
            WM_PAINT => {
                let _ = ValidateRect(Some(hwnd), None);
                with_app(App::paint);
                let _ = DwmFlush(); // one frame per refresh of the screen, however fast the output comes
                LRESULT(0)
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => match with_app(|app| app.message(msg, wp, lp)).unwrap_or(After::Default) {
                After::Default => default(),
                after => {
                    finish(hwnd, after);
                    LRESULT(0)
                }
            },
        }
    }
}

/// The hidden window that gets the shortcut, in this copy of the program or in another.
fn listener() -> Option<HWND> {
    unsafe { FindWindowExW(Some(HWND_MESSAGE), None, w!("Static"), LISTENER) }.ok()
}

/// Win and the key under Esc, whatever the keyboard's language puts on it.
fn claim_key(hwnd: HWND) -> bool {
    let claimed = unsafe { RegisterHotKey(Some(hwnd), 1, MOD_WIN | MOD_NOREPEAT, MapVirtualKeyW(0x29, MAPVK_VSC_TO_VK)) }.is_ok();
    if !claimed { message(hwnd, &format!("{} is already used by another program.", key_name())) }
    claimed
}

fn key_name() -> String {
    let sign = unsafe { MapVirtualKeyW(MapVirtualKeyW(0x29, MAPVK_VSC_TO_VK), MAPVK_VK_TO_CHAR) };
    format!("Win+{}", char::from_u32(sign & 0xffff).unwrap_or('`'))
}

/// Sleeps until the shortcut is pressed; false when there is nothing to wait for.
fn wait_for_key() -> Result<bool> {
    unsafe {
        if listener().is_some() { return Ok(false) }
        let hwnd = CreateWindowExW(WINDOW_EX_STYLE(0), w!("Static"), LISTENER, WINDOW_STYLE(0), 0, 0, 0, 0, Some(HWND_MESSAGE), None, None, None)?;
        if !claim_key(hwnd) { return Ok(false) }
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            match msg.message {
                WM_HOTKEY => return Ok(true),
                WM_OFF => break,
                _ => { DispatchMessageW(&msg); }
            }
        }
        Ok(false)
    }
}

/// The shortcut: away when the user is in the window, else here.
fn summon(hwnd: HWND) {
    unsafe {
        let shown = IsWindowVisible(hwnd).as_bool();
        if shown && GetForegroundWindow() == hwnd {
            let _ = ShowWindow(hwnd, SW_HIDE);
            return;
        }
        if !shown && !IsZoomed(hwnd).as_bool() { dock(hwnd) }
        let _ = ShowWindow(hwnd, if IsIconic(hwnd).as_bool() { SW_RESTORE } else { SW_SHOW });
        let _ = SetForegroundWindow(hwnd);
    }
}

/// Along the top of the screen the mouse is on, as tall as it was.
fn dock(hwnd: HWND) {
    unsafe {
        let (mut mouse, mut screen) = (POINT::default(), MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() });
        let _ = GetCursorPos(&mut mouse);
        if !GetMonitorInfoW(MonitorFromPoint(mouse, MONITOR_DEFAULTTONEAREST), &mut screen).as_bool() { return }
        let work = screen.rcWork;
        // twice: a screen with another scale changes the window's size when it gets there
        for _ in 0..2 {
            let (mut now, edge) = (RECT::default(), frame(hwnd)); // the side edges are invisible, so they go past the screen's
            let _ = GetWindowRect(hwnd, &mut now);
            let height = (now.bottom - now.top).min(work.bottom - work.top + edge);
            let _ = SetWindowPos(hwnd, None, work.left - edge, work.top, work.right - work.left + 2 * edge, height, SWP_NOZORDER | SWP_NOACTIVATE);
        }
    }
}

fn corners(hwnd: HWND, how: DWM_WINDOW_CORNER_PREFERENCE) {
    let _ = unsafe { DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &how as *const _ as _, 4) };
}

/// The drop-down was turned off while its window has shells in it: it stays, as an ordinary window.
fn settle(hwnd: HWND) {
    with_app(|app| app.drop = false);
    unsafe {
        if let Some(listener) = listener() { let _ = DestroyWindow(listener); } // and the shortcut with it
        let _ = ShowWindow(hwnd, SW_HIDE); // the taskbar only looks at the style when a window appears
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, GetWindowLongPtrW(hwnd, GWL_EXSTYLE) & !(WS_EX_TOOLWINDOW.0 as isize));
        SetWindowLongPtrW(hwnd, GWL_STYLE, GetWindowLongPtrW(hwnd, GWL_STYLE) | WS_SYSMENU.0 as isize);
        corners(hwnd, DWMWCP_DEFAULT);
        let _ = ShowWindow(hwnd, SW_SHOW);
    }
}

fn start_drop_down() -> std::io::Result<()> {
    std::process::Command::new(std::env::current_exe()?).arg(DROP).spawn().map(|_| ())
}

/// Turns the drop-down on or off, now and for the next sign-ins.
fn toggle_drop_down(hwnd: HWND) {
    const RUN: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
    const NAME: PCWSTR = w!("Console Labs drop-down");
    unsafe {
        if let Some(listener) = listener() {
            let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN, NAME); // may be gone already
            let _ = PostMessageW(Some(listener), WM_OFF, WPARAM(0), LPARAM(0));
            return;
        }
        if !claim_key(hwnd) { return }
        let _ = UnregisterHotKey(Some(hwnd), 1); // it was free: the copy started here takes it
        let on = std::env::current_exe().and_then(|exe| {
            let command = HSTRING::from(format!("\"{}\" {DROP}", exe.display()));
            RegSetKeyValueW(HKEY_CURRENT_USER, RUN, NAME, REG_SZ.0, Some(command.as_ptr() as _), (command.len() as u32 + 1) * 2).ok()?;
            start_drop_down()
        });
        if let Err(e) = on { message(hwnd, &format!("The drop-down terminal could not be turned on: {e}")) }
    }
}

fn finish(hwnd: HWND, after: After) {
    match after {
        After::Nothing | After::Default => {}
        After::Menu => menu(hwnd),
        After::Paste => paste(hwnd),
        After::Update => update(hwnd),
        After::Say(text) => message(hwnd, &text),
        After::Show(how) => unsafe { let _ = ShowWindow(hwnd, how); },
        After::Move(r) => unsafe {
            let _ = SetWindowPos(hwnd, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
        },
    }
}

impl App {
    fn message(&mut self, msg: u32, wp: WPARAM, lp: LPARAM) -> After {
        let at = (lp.0 as i16 as i32, (lp.0 >> 16) as i16 as i32);
        match msg {
            WM_NEWS => {
                redraw(self.hwnd);
                for news in std::mem::take(&mut *NEWS.lock().unwrap()) {
                    self.news(news);
                }
                return After::Nothing;
            }
            WM_SIZE if wp.0 != SIZE_MINIMIZED as usize => {
                let _ = self.gfx.resize(client(self.hwnd)); // out of memory: the old picture stays
                self.fit();
                self.paint(); // at once, so the content keeps up with the edge being dragged
            }
            WM_DPICHANGED => {
                let _ = self.gfx.set_font(&self.theme, (wp.0 & 0xffff) as f32 / 96.0);
                self.fit(); // Windows may keep the size, and then no WM_SIZE follows
                return After::Move(unsafe { *(lp.0 as *const RECT) });
            }
            WM_SETFOCUS | WM_KILLFOCUS => {
                self.focused = msg == WM_SETFOCUS;
                self.tell_focus(self.focused);
                redraw(self.hwnd);
            }
            WM_CHAR | WM_SYSCHAR => return self.char(wp.0 as u16, msg == WM_SYSCHAR),
            WM_NCMOUSEMOVE => {
                self.hover(button(wp.0 as u32).map(Zone::Button), TME_LEAVE | TME_NONCLIENT);
                return After::Default;
            }
            WM_NCMOUSELEAVE | WM_MOUSELEAVE => self.hover(None, TME_LEAVE),
            WM_NCLBUTTONUP => match button(wp.0 as u32) {
                Some(0) => return After::Show(if self.drop { SW_HIDE } else { SW_MINIMIZE }),
                Some(1) => return After::Show(if unsafe { IsZoomed(self.hwnd) }.as_bool() { SW_RESTORE } else { SW_MAXIMIZE }),
                Some(_) => { let _ = unsafe { PostMessageW(Some(self.hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)) }; }
                None => return After::Default,
            },
            // it has no taskbar button to come back from
            WM_SYSCOMMAND if self.drop && wp.0 & 0xfff0 == SC_MINIMIZE as usize => return After::Show(SW_HIDE),
            WM_LBUTTONDOWN if at.1 < bar_height(self.hwnd) || self.in_strip(at) => {
                self.pressed = self.zone(at);
                if let Some(Zone::Tab(i)) = self.pressed { self.show(i) }
            }
            WM_LBUTTONUP if self.pressed.is_some() => {
                let pressed = self.pressed.take();
                if pressed == self.zone(at) {
                    match pressed {
                        Some(Zone::Close(i)) => self.close(i),
                        Some(Zone::New) => return self.open(),
                        Some(Zone::Update) => return After::Update,
                        Some(Zone::Later) => self.news(News::Later),
                        _ => {}
                    }
                }
            }
            WM_MBUTTONUP => if let Some(Zone::Tab(i) | Zone::Close(i)) = self.zone(at) { self.close(i) },
            WM_LBUTTONDOWN => {
                self.pressed = None; // the button may have come up outside the window
                self.moving = self.line_at(at);
                if self.moving.is_some() {
                    unsafe { SetCapture(self.hwnd) };
                } else {
                    self.focus_at(at);
                    self.press(at);
                }
            }
            WM_MOUSEMOVE => {
                self.hover(self.zone(at), TME_LEAVE);
                if wp.0 & 1 != 0 {
                    match self.moving {
                        Some(line) => self.move_line(line, at),
                        None => self.drag(at),
                    }
                }
            }
            WM_LBUTTONUP => {
                let _ = unsafe { ReleaseCapture() };
                if self.moving.take().is_none() && !std::mem::take(&mut self.selecting) { self.report(self.pane(), 0, at, false); }
            }
            WM_RBUTTONDOWN if at.1 >= bar_height(self.hwnd) && !self.in_strip(at) => {
                self.focus_at(at);
                // as in Windows Terminal: copies what is selected, else pastes; Ctrl keeps the menu, as in PuTTY
                if !self.report(self.pane(), 2, at, true) && !mods().ctrl && !self.copy() { return After::Paste }
            }
            WM_RBUTTONUP => if at.1 < bar_height(self.hwnd) || (!self.report(self.pane(), 2, at, false) && mods().ctrl) { return After::Menu },
            WM_MOUSEWHEEL => self.scroll_wheel((wp.0 >> 16) as i16 as i32, at),
            _ => return After::Default,
        }
        After::Nothing
    }

    fn news(&mut self, news: News) {
        match news {
            News::Theme(theme) if theme != self.theme => {
                self.theme = theme;
                backdrop(self.hwnd, &self.theme);
                let _ = self.gfx.set_font(&self.theme, self.gfx.scale);
                self.fit();
            }
            News::Theme(_) => {}
            News::Update(release) => {
                // the whole bar again only for a version not yet put off
                if self.update.as_ref().is_none_or(|old| old.version != release.version) {
                    (self.later, self.failed) = (false, None);
                    dialog::say(self.hwnd, &format!("Version {} is ready. Control Shift U installs it, Control Shift L puts it off.", release.version));
                }
                self.update = Some(release);
                self.strip();
            }
            News::Later => {
                (self.later, self.failed) = (true, None);
                self.strip();
            }
            News::NotUpdated(why) => {
                (self.updating, self.later, self.failed) = (false, false, Some(why));
                self.strip();
            }
            News::Term(id, event) => {
                // the pane may be closed by now
                let Some(place) = self.tabs.iter().position(|t| t.panes.iter().any(|p| p.id == id)) else { return };
                let Some(pane) = self.tabs[place].panes.iter_mut().find(|p| p.id == id) else { return };
                match event {
                    Event::PtyWrite(text) => pane.send(text),
                    Event::Title(title) => {
                        pane.title = short_title(title);
                        self.name_window();
                    }
                    Event::ResetTitle => {
                        pane.title = "PowerShell".into();
                        self.name_window();
                    }
                    Event::ColorRequest(i, reply) => {
                        let rgb = draw::indexed(i, &self.theme, pane.term.lock().renderable_content().colors);
                        pane.send(reply(rgb));
                    }
                    Event::Exit | Event::ChildExit(_) => self.close_pane(place, id),
                    _ => {}
                }
            }
        }
    }

    fn tab(&self) -> &Tab {
        &self.tabs[self.active]
    }

    /// The pane that gets the keys.
    fn pane(&self) -> &Pane {
        self.tab().pane()
    }

    /// The window is called what its pane is, for the taskbar and Alt+Tab.
    fn name_window(&self) {
        let _ = unsafe { SetWindowTextW(self.hwnd, &HSTRING::from(self.pane().title.as_str())) };
    }

    fn show(&mut self, place: usize) {
        self.active = place;
        self.selecting = false;
        self.moving = None;
        SHOWN.store(self.tab().id, Relaxed);
        self.name_window();
        redraw(self.hwnd);
    }

    fn open(&mut self) -> After {
        match Pane::open(self.hwnd, self.next_id, self.next_id, self.gfx.area(client(self.hwnd)), &self.gfx, None) {
            Ok(pane) => {
                self.next_id += 1;
                self.tabs.push(Tab::new(pane));
                self.show(self.tabs.len() - 1);
                After::Nothing
            }
            Err(e) => After::Say(no_shell(e)),
        }
    }

    /// Opens a shell on the right of this one or below it, unless there is no room for a usable one.
    fn split(&mut self, down: bool) -> After {
        let (id, tab) = (self.next_id, self.tab());
        let mut layout = tab.layout.clone();
        layout.split(tab.focus, id, down);
        let (places, _) = layout.lay(self.gfx.area(client(self.hwnd)), self.gfx.px(1.0).max(1));
        let Some((_, rect)) = places.into_iter().find(|p| p.0 == id) else { return After::Nothing };
        let (cols, lines) = self.gfx.grid(rect);
        if cols < 10 || lines < 3 { return After::Nothing }
        match Pane::open(self.hwnd, tab.id, id, rect, &self.gfx, None) {
            Ok(pane) => {
                self.next_id += 1;
                let tab = &mut self.tabs[self.active];
                tab.panes.push(pane);
                tab.layout = layout;
                self.fit();
                self.focus(id);
                After::Nothing
            }
            Err(e) => After::Say(no_shell(e)),
        }
    }

    fn close_pane(&mut self, place: usize, id: usize) {
        let tab = &mut self.tabs[place];
        if tab.panes.len() == 1 { return self.close(place) }
        let Some(gone) = tab.panes.iter().position(|p| p.id == id).map(|i| tab.panes.remove(i)) else { return };
        tab.layout.remove(id);
        self.moving = None;
        self.fit();
        let tab = &mut self.tabs[place];
        if tab.focus == id {
            // whoever has the room now
            let middle = ((gone.rect.0 + gone.rect.2) / 2, (gone.rect.1 + gone.rect.3) / 2);
            tab.focus = tab.at(middle).unwrap_or(&tab.panes[0]).id;
            if place == self.active {
                self.selecting = false;
                self.tell_focus(self.focused);
            }
        }
        self.name_window();
        redraw(self.hwnd);
    }

    fn focus(&mut self, id: usize) {
        if id == self.tab().focus { return }
        self.tell_focus(false);
        self.tabs[self.active].focus = id;
        self.selecting = false;
        self.tell_focus(self.focused);
        self.name_window();
        redraw(self.hwnd);
    }

    fn focus_at(&mut self, at: (i32, i32)) {
        if let Some(id) = self.tab().at(at).map(|p| p.id) { self.focus(id) }
    }

    /// Tells the program in the pane, if it asked, that the keys go to it or no longer do.
    fn tell_focus(&self, on: bool) {
        let pane = self.pane();
        if pane.mode().contains(TermMode::FOCUS_IN_OUT) { pane.send(if on { "\x1b[I" } else { "\x1b[O" }) }
    }

    /// The line between panes within reach of the mouse.
    fn line_at(&self, (x, y): (i32, i32)) -> Option<usize> {
        let near = self.gfx.px(4.0);
        self.tab().lines.iter().position(|l| x >= l.at.0 - near && x < l.at.2 + near && y >= l.at.1 - near && y < l.at.3 + near)
    }

    fn move_line(&mut self, line: usize, at: (i32, i32)) {
        let tab = &mut self.tabs[self.active];
        let Some(Line { area, down, .. }) = tab.lines.get(line).copied() else { return };
        let Some(share) = tab.layout.share(line) else { return };
        let (from, to, now) = if down { (area.1, area.3, at.1) } else { (area.0, area.2, at.0) };
        *share = layout::keep((now - from) as f32 / (to - from).max(1) as f32);
        self.fit();
        redraw(self.hwnd);
    }

    /// Alt and an arrow go to the pane that way, with Shift they move the line; false when there is none.
    fn arrow(&mut self, key: VIRTUAL_KEY, shift: bool) -> bool {
        let step = match key {
            VK_LEFT => (-1, 0),
            VK_RIGHT => (1, 0),
            VK_UP => (0, -1),
            VK_DOWN => (0, 1),
            _ => return false,
        };
        let tab = &mut self.tabs[self.active];
        if shift {
            let moved = tab.layout.nudge(tab.focus, step.1 != 0, 0.05 * (step.0 + step.1) as f32);
            if moved {
                self.fit();
                redraw(self.hwnd);
            }
            return moved;
        }
        let places: Vec<_> = tab.panes.iter().map(|p| (p.id, p.rect)).collect();
        let next = layout::beside(&places, tab.focus, step);
        if let Some(id) = next { self.focus(id) }
        next.is_some()
    }

    fn close(&mut self, place: usize) {
        if self.tabs.len() == 1 {
            let _ = unsafe { PostMessageW(Some(self.hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)) };
            return;
        }
        self.tabs.remove(place);
        // the tab on show stays; when it was the one closed, its right neighbour takes the place
        let next = if place < self.active { self.active - 1 } else { self.active.min(self.tabs.len() - 1) };
        self.show(next);
    }

    /// Shows or folds the bar; the panes give it its room.
    fn strip(&mut self) {
        let shown = self.update.is_some() && !self.later;
        if shown != self.gfx.strip {
            self.gfx.strip = shown;
            self.fit();
        }
        redraw(self.hwnd);
    }

    fn in_strip(&self, at: (i32, i32)) -> bool {
        self.gfx.strip && at.1 >= client(self.hwnd).1 as i32 - self.gfx.px(draw::STRIP)
    }

    fn zone(&self, at: (i32, i32)) -> Option<Zone> {
        let (width, height) = client(self.hwnd);
        if self.in_strip(at) { return draw::strip_zone(at, (width as i32, height as i32), self.gfx.scale) }
        draw::zone(at, width as i32, self.tabs.len(), self.update.is_some() && self.later, self.gfx.scale)
    }

    fn paint(&mut self) {
        if unsafe { IsIconic(self.hwnd) }.as_bool() { return }
        let maximized = unsafe { IsZoomed(self.hwnd) }.as_bool();
        let titles: Vec<&str> = self.tabs.iter().map(|t| t.pane().title.as_str()).collect();
        let heading = match (&self.failed, &self.update) {
            (Some(_), _) => "Update not installed".to_string(),
            (None, Some(release)) => format!("Version {} is ready", release.version),
            _ => String::new(),
        };
        let strip = self.update.as_ref().filter(|_| !self.later).map(|release| {
            let notes = self.failed.as_deref().unwrap_or(&release.notes);
            (heading.as_str(), notes, if self.updating { "Updating…" } else { "Install and restart" })
        });
        let update = self.update.as_ref().filter(|_| self.later).map(|_| if self.updating { "Updating…" } else { "Update" });
        let bar = Bar { tabs: &titles, active: self.active, focused: self.focused, maximized, hot: self.hot, update, strip };
        self.gfx.frame(&self.theme, &bar);
        let tab = &self.tabs[self.active];
        for pane in &tab.panes {
            let here = pane.id == tab.focus;
            self.gfx.pane(&pane.term.lock(), pane.rect, &self.theme, here && self.focused, here && tab.panes.len() > 1);
        }
        for line in &tab.lines { self.gfx.line(line.at, &self.theme) }
        // the copy only fails while the screen is locked or gone; Windows asks for a new frame afterwards
        let _ = self.gfx.present();
    }

    /// Puts every pane in its place, and gives its shell as many columns and lines as there is room for.
    fn fit(&mut self) {
        let (area, gap, cell) = (self.gfx.area(client(self.hwnd)), self.gfx.px(1.0).max(1), self.gfx.cell());
        for tab in &mut self.tabs {
            let (places, lines) = tab.layout.lay(area, gap);
            tab.lines = lines;
            for (id, rect) in places {
                let Some(pane) = tab.panes.iter_mut().find(|p| p.id == id) else { continue };
                pane.rect = rect;
                let grid = self.gfx.grid(rect);
                if grid == pane.grid { continue }
                pane.grid = grid;
                pane.term.lock().resize(Size(grid.0, grid.1));
                let _ = pane.shell.send(Msg::Resize(window_size(grid, cell)));
            }
        }
    }

    /// Something the user typed: back to the prompt, selection gone.
    fn type_in(&mut self, text: impl Into<String>) {
        {
            let mut term = self.pane().term.lock();
            term.selection = None;
            term.scroll_display(Scroll::Bottom);
        }
        self.pane().send(text);
        redraw(self.hwnd);
    }

    fn key(&mut self, key: VIRTUAL_KEY) -> Option<After> {
        let m = mods();
        let mode = self.pane().mode();
        let selected = self.pane().term.lock().selection.as_ref().is_some_and(|s| !s.is_empty());
        let count = self.tabs.len();
        match key {
            VK_T if m.ctrl && m.shift && !m.alt => return Some(self.open()),
            VK_U if m.ctrl && m.shift && !m.alt && self.update.is_some() => return Some(After::Update),
            VK_L if m.ctrl && m.shift && !m.alt && self.gfx.strip => self.news(News::Later),
            VK_W if m.ctrl && m.shift && !m.alt => self.close_pane(self.active, self.tab().focus),
            VK_OEM_PLUS if m.alt && m.shift && !m.ctrl => return Some(self.split(false)),
            VK_OEM_MINUS if m.alt && m.shift && !m.ctrl => return Some(self.split(true)),
            _ if m.alt && !m.ctrl && self.arrow(key, m.shift) => {}
            VK_UP | VK_DOWN if m.ctrl && !m.alt && !m.shift && !mode.contains(TermMode::ALT_SCREEN) && self.jump(key == VK_UP) => {}
            VK_TAB if m.ctrl && !m.alt => self.show((self.active + if m.shift { count - 1 } else { 1 }) % count),
            VK_C if m.ctrl && !m.alt && (m.shift || selected) => { self.copy(); }
            VK_INSERT if m.ctrl && !m.alt && !m.shift => { self.copy(); }
            VK_V if m.ctrl && !m.alt => return Some(After::Paste),
            VK_INSERT if m.shift && !m.alt && !m.ctrl => return Some(After::Paste),
            VK_PRIOR | VK_NEXT | VK_HOME | VK_END if m.shift && !m.ctrl && !m.alt && !mode.contains(TermMode::ALT_SCREEN) => {
                self.pane().term.lock().scroll_display(match key {
                    VK_PRIOR => Scroll::PageUp,
                    VK_NEXT => Scroll::PageDown,
                    VK_HOME => Scroll::Top,
                    _ => Scroll::Bottom,
                });
                redraw(self.hwnd);
            }
            _ => self.type_in(keys::encode(key, m, mode.contains(TermMode::APP_CURSOR))?),
        }
        Some(After::Nothing)
    }

    fn char(&mut self, unit: u16, alt: bool) -> After {
        if alt && unit == ' ' as u16 { return After::Default } // the window menu
        if (0xd800..0xdc00).contains(&unit) {
            self.surrogate = Some(unit);
            return After::Nothing;
        }
        let units = [self.surrogate.take().unwrap_or(0), unit];
        let units = if units[0] == 0 { &units[1..] } else { &units[..] };
        let text = String::from_utf16_lossy(units);
        self.type_in(if alt { format!("\x1b{text}") } else { text });
        After::Nothing
    }

    /// Lights up the part of the title bar under the mouse; `leave` is how to hear that the mouse went away.
    fn hover(&mut self, hot: Option<Zone>, leave: TRACKMOUSEEVENT_FLAGS) {
        if hot.is_some() {
            let mut track = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: leave, hwndTrack: self.hwnd, dwHoverTime: 0 };
            let _ = unsafe { TrackMouseEvent(&mut track) };
        }
        if hot != self.hot {
            self.hot = hot;
            redraw(self.hwnd);
        }
    }

    /// Tells a program that asked for the mouse; false when none did, or Shift keeps the mouse for selecting.
    fn report(&self, pane: &Pane, button: u32, at: (i32, i32), down: bool) -> bool {
        let mode = pane.mode();
        if !mode.intersects(TermMode::MOUSE_MODE) || !mode.contains(TermMode::SGR_MOUSE) || mods().shift { return false }
        let (col, row, _) = self.gfx.cell_at(pane.rect, at, pane.grid);
        pane.send(format!("\x1b[<{button};{};{}{}", col + 1, row + 1, if down { 'M' } else { 'm' }));
        true
    }

    fn place(&self, at: (i32, i32), offset: usize) -> (Point, Side) {
        let (col, row, right) = self.gfx.cell_at(self.pane().rect, at, self.pane().grid);
        (viewport_to_point(offset, Point::new(row, Column(col))), if right { Side::Right } else { Side::Left })
    }

    fn press(&mut self, at: (i32, i32)) {
        unsafe { SetCapture(self.hwnd) };
        if self.report(self.pane(), 0, at, true) { return }
        let now = unsafe { GetMessageTime() };
        let (time, last, count) = self.click;
        let near = (at.0 - last.0).abs() < 5 && (at.1 - last.1).abs() < 5;
        let again = near && now.wrapping_sub(time) as u32 <= unsafe { GetDoubleClickTime() };
        self.click = (now, at, if again { count % 3 + 1 } else { 1 });
        let kind = [SelectionType::Simple, SelectionType::Semantic, SelectionType::Lines][self.click.2 as usize - 1];
        self.selecting = true;
        {
            let mut term = self.pane().term.lock();
            let (point, side) = self.place(at, term.grid().display_offset());
            term.selection = Some(Selection::new(kind, point, side));
        }
        redraw(self.hwnd);
    }

    fn drag(&mut self, at: (i32, i32)) {
        if !self.selecting {
            if self.pane().mode().intersects(TermMode::MOUSE_DRAG | TermMode::MOUSE_MOTION) { self.report(self.pane(), 32, at, true); }
            return;
        }
        {
            let (mut term, rect) = (self.pane().term.lock(), self.pane().rect);
            if at.1 < rect.1 { term.scroll_display(Scroll::Delta(1)) }
            if at.1 >= rect.3 { term.scroll_display(Scroll::Delta(-1)) }
            let (point, side) = self.place(at, term.grid().display_offset());
            if let Some(s) = term.selection.as_mut() { s.update(point, side) }
        }
        redraw(self.hwnd);
    }

    fn scroll_wheel(&mut self, delta: i32, screen: (i32, i32)) {
        self.wheel += delta * 3; // three lines a notch; touchpads send parts of one
        let lines = self.wheel / 120;
        self.wheel %= 120;
        if lines == 0 { return }
        let mut p = POINT { x: screen.0, y: screen.1 };
        let _ = unsafe { ScreenToClient(self.hwnd, &mut p) };
        let pane = self.tab().at((p.x, p.y)).unwrap_or(self.pane()); // the one under the mouse, wherever the keys go
        if self.report(pane, if lines > 0 { 64 } else { 65 }, (p.x, p.y), true) { return }
        let mode = pane.mode();
        if mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL) {
            let key = if lines > 0 { VK_UP } else { VK_DOWN };
            let step = keys::encode(key, Mods::default(), mode.contains(TermMode::APP_CURSOR)).unwrap_or_default();
            pane.send(step.repeat(lines.unsigned_abs() as usize));
            return;
        }
        pane.term.lock().scroll_display(Scroll::Delta(lines));
        redraw(self.hwnd);
    }

    /// Goes to the command before or after the selected one and selects what it printed, or the command itself when
    /// that is nothing; false when the shell marks no commands.
    fn jump(&mut self, up: bool) -> bool {
        let mut term = self.pane().term.lock();
        let mut blocks = blocks::blocks(&term);
        if blocks.is_empty() { return false }
        blocks.pop_if(|last| last.output.is_none()); // the prompt that waits for a command
        let here = term.selection.as_ref().and_then(|s| s.to_range(&term)).map(|r| r.start.line);
        let now = here.and_then(|line| blocks.iter().position(|b| (b.top..=b.bottom).contains(&line)));
        let next = match now {
            None if up => blocks.last(),
            None => None,
            Some(i) => blocks.get(if up { i.saturating_sub(1) } else { i + 1 }),
        };
        if let Some(block) = next {
            let (from, to) = block.output.unwrap_or((block.top, block.command));
            let mut selection = Selection::new(SelectionType::Simple, Point::new(from, Column(0)), Side::Left);
            selection.update(Point::new(to, term.last_column()), Side::Right);
            term.selection = Some(selection);
            let offset = term.grid().display_offset() as i32;
            if block.top.0 + offset < 0 || to.0 + offset >= term.screen_lines() as i32 {
                term.scroll_display(Scroll::Delta(-block.top.0 - offset)); // to the top; the engine stops at the ends
            }
        } else {
            term.selection = None;
            term.scroll_display(Scroll::Bottom);
        }
        drop(term);
        redraw(self.hwnd);
        true
    }

    /// The command at a pixel that printed something, by its number.
    fn block_at(&self, at: (i32, i32)) -> Option<String> {
        let term = self.pane().term.lock();
        let line = self.place(at, term.grid().display_offset()).0.line;
        blocks::blocks(&term).into_iter().find(|b| (b.top..=b.bottom).contains(&line) && b.output.is_some()).map(|b| b.id)
    }

    fn copy_output(&self, id: &str) {
        let term = self.pane().term.lock();
        let Some((from, to)) = blocks::blocks(&term).into_iter().find(|b| b.id == id).and_then(|b| b.output) else { return };
        let text = term.bounds_to_string(Point::new(from, Column(0)), Point::new(to, term.last_column()));
        drop(term);
        let _ = set_clipboard(self.hwnd, &text); // another program holds it: the old content stays, as with Copy
    }

    /// False when there was nothing to copy.
    fn copy(&mut self) -> bool {
        let text = self.pane().term.lock().selection_to_string();
        let Some(text) = text.filter(|t| !t.is_empty()) else { return false };
        if set_clipboard(self.hwnd, &text).is_ok() { self.pane().term.lock().selection = None }
        redraw(self.hwnd);
        true
    }
}

fn paste(hwnd: HWND) {
    let Some(text) = clipboard(hwnd).filter(|t| !t.is_empty()) else { return };
    let Some((id, bracketed)) = with_app(|app| (app.pane().id, app.pane().mode().contains(TermMode::BRACKETED_PASTE))) else { return };
    // without brackets the shell runs every line as it arrives
    if !bracketed && text.trim_end().contains('\n') {
        let question = format!("Paste {} lines? The shell runs each one as it arrives.", text.trim_end().lines().count());
        if !confirm(hwnd, &question, 0) { return }
    }
    type_into(id, keys::paste(&text, bracketed));
}

/// Types only while the pane that was asked about still gets the keys: a shell can end while a question or a menu is open.
fn type_into(id: usize, text: String) {
    with_app(|app| if app.pane().id == id { app.type_in(text) });
}

fn update(hwnd: HWND) {
    let Some(release) = with_app(|app| app.update.clone().filter(|_| !app.updating)).flatten() else { return };
    let question = format!(
        "Install Console Labs {}? You have {}.\n\nEvery Console Labs window closes, with the programs running in it, and a new one opens.",
        release.version, update::VERSION,
    );
    // Cancel has the focus: saying yes closes every terminal
    if !confirm(hwnd, &question, 1) { return }
    with_app(|app| app.updating = true);
    redraw(hwnd);
    let window = hwnd.0 as isize;
    std::thread::spawn(move || tell(window, News::NotUpdated(update::install(&release))));
}

/// Looks for a newer version soon after the start and then once a day, and downloads it without a word; without an
/// answer or the file, again in an hour. Once the file is here it is said once.
fn watch_updates(hwnd: isize) {
    let mut wait = 5;
    loop {
        std::thread::sleep(Duration::from_secs(wait));
        let found = update::check().and_then(|found| found.map(|release| update::download(&release).map(|()| release)).transpose());
        wait = if found.is_ok() { 24 * 3600 } else { 3600 };
        let Ok(Some(release)) = found else { continue };
        tell(hwnd, News::Update(release));
    }
}

fn menu(hwnd: HWND) {
    const NEW: usize = 4;
    const CLOSE: usize = 5;
    const DROPS: usize = 6;
    const RIGHT: usize = 7;
    const BELOW: usize = 8;
    const OUTPUT: usize = 9;
    const BEFORE: usize = 10;
    const UPDATE: usize = 11;
    const DEFAULT: usize = 12;
    const LABS: usize = 13;
    const COPY: usize = 1;
    const PASTE: usize = 2;
    const THEME: usize = 3;
    const HOST: usize = 100;
    let config = std::env::home_dir().map(|h| h.join(".ssh").join("config"));
    let hosts = config::ssh_hosts(&config.and_then(|p| std::fs::read_to_string(p).ok()).unwrap_or_default());
    // ssh is typed at the prompt, so inside a full-screen program there is nowhere to type it
    let Some((id, selected, busy, split, newer)) = with_app(|app| {
        let term = app.pane().term.lock(); // once: asking twice in one expression waits for itself
        (app.pane().id, term.selection.as_ref().is_some_and(|s| !s.is_empty()), term.mode().contains(TermMode::ALT_SCREEN), app.tab().panes.len() > 1, app.update.clone().filter(|_| !app.updating))
    }) else { return };
    let mut p = POINT::default();
    let block = unsafe {
        let _ = GetCursorPos(&mut p);
        let mut inside = p;
        let _ = ScreenToClient(hwnd, &mut inside);
        with_app(|app| if busy || inside.y < bar_height(hwnd) { None } else { app.block_at((inside.x, inside.y)) }).flatten()
    };
    let picked = unsafe {
        let (Ok(menu), Ok(ssh)) = (CreatePopupMenu(), CreatePopupMenu()) else { return };
        for (i, host) in hosts.iter().enumerate() {
            let _ = AppendMenuW(ssh, MF_STRING, HOST + i, &HSTRING::from(host.as_str()));
        }
        let on = |yes: bool| if yes { MF_ENABLED } else { MF_GRAYED };
        let _ = AppendMenuW(menu, MF_STRING, NEW, w!("&New tab\tCtrl+Shift+T"));
        let _ = AppendMenuW(menu, MF_STRING, RIGHT, w!("Split to the &right\tAlt+Shift++"));
        let _ = AppendMenuW(menu, MF_STRING, BELOW, w!("Split &below\tAlt+Shift+-"));
        let _ = AppendMenuW(menu, MF_STRING, CLOSE, if split { w!("C&lose pane\tCtrl+Shift+W") } else { w!("C&lose tab\tCtrl+Shift+W") });
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
        let _ = AppendMenuW(menu, on(selected), COPY, w!("&Copy\tCtrl+Shift+C"));
        let _ = AppendMenuW(menu, on(block.is_some()), OUTPUT, w!("Copy &output of this command"));
        let _ = AppendMenuW(menu, MF_STRING, PASTE, w!("&Paste\tCtrl+V"));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
        let _ = AppendMenuW(menu, on(!busy), BEFORE, w!("Pre&vious command\tCtrl+Up"));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
        let _ = AppendMenuW(menu, MF_POPUP | on(!hosts.is_empty() && !busy), ssh.0 as usize, w!("&SSH"));
        let _ = AppendMenuW(menu, on(!busy), LABS, w!("Pro&grams with commands\tlabs"));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
        let _ = AppendMenuW(menu, MF_STRING, THEME, w!("Edit &theme"));
        let ticked = if listener().is_some() { MF_CHECKED } else { MF_UNCHECKED };
        let _ = AppendMenuW(menu, ticked, DROPS, &HSTRING::from(format!("&Drop down with {} (starts with Windows)", key_name())));
        let default = handoff::state();
        let ticked = if default == Some(true) { MF_CHECKED } else { MF_UNCHECKED };
        let _ = AppendMenuW(menu, ticked | on(default.is_some()), DEFAULT, w!("Default ter&minal of Windows"));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
        let version = newer.as_ref().map_or(format!("Console Labs {}", update::VERSION), |r| format!("Install &version {}\tCtrl+Shift+U", r.version));
        let _ = AppendMenuW(menu, on(newer.is_some()), UPDATE, &HSTRING::from(version));
        let picked = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON, p.x, p.y, None, hwnd, None).0 as usize;
        let _ = DestroyMenu(menu);
        picked
    };
    match picked {
        NEW => if let Some(after) = with_app(App::open) { finish(hwnd, after) },
        RIGHT | BELOW => if let Some(after) = with_app(|app| app.split(picked == BELOW)) { finish(hwnd, after) },
        // what the menu was opened on: it may have closed by itself since
        CLOSE => { with_app(|app| if app.pane().id == id { app.close_pane(app.active, id) }); }
        COPY => { with_app(App::copy); }
        OUTPUT => { with_app(|app| if let Some(block) = block.filter(|_| app.pane().id == id) { app.copy_output(&block) }); }
        BEFORE => { with_app(|app| app.jump(true)); }
        PASTE => paste(hwnd),
        THEME => edit_theme(hwnd),
        DROPS => toggle_drop_down(hwnd),
        DEFAULT => if let Err(e) = handoff::toggle() { message(hwnd, &format!("The default terminal could not be changed: {e}")) },
        UPDATE => update(hwnd),
        LABS => type_into(id, "labs\r".into()),
        n if n >= HOST => type_into(id, format!("ssh {}\r", hosts[n - HOST])),
        _ => {}
    }
}

/// The user's own file, which updates and uninstalling leave alone.
fn theme_path() -> PathBuf {
    PathBuf::from(std::env::var_os("APPDATA").unwrap_or_default()).join("ProtagonistLabs").join("Console Labs").join("theme.conf")
}

fn edit_theme(hwnd: HWND) {
    let path = theme_path();
    if !path.exists() && let Err(e) = std::fs::write(&path, config::DEFAULT_THEME) {
        message(hwnd, &format!("{} could not be written: {e}", path.display()));
        return;
    }
    let quoted = HSTRING::from(format!("\"{}\"", path.display()));
    unsafe { ShellExecuteW(Some(hwnd), w!("open"), &HSTRING::from(system_file("notepad.exe")), &quoted, None, SW_SHOWNORMAL) };
}

/// Sleeps until something changes in the theme's folder, then reads the theme again.
fn watch_theme(hwnd: isize) {
    let path = theme_path();
    let folder = path.parent().unwrap_or(&path);
    let _ = std::fs::create_dir_all(folder); // without it there is nothing to watch, and writing the theme says why
    let folder = HSTRING::from(folder.as_os_str());
    unsafe {
        let Ok(change) = FindFirstChangeNotificationW(&folder, false, FILE_NOTIFY_CHANGE_LAST_WRITE | FILE_NOTIFY_CHANGE_FILE_NAME) else { return };
        while WaitForSingleObject(change, INFINITE) == WAIT_OBJECT_0 {
            // an editor may still hold the file: its next write wakes this again
            if let Ok(text) = std::fs::read_to_string(&path) { tell(hwnd, News::Theme(Theme::parse(&text))) }
            if FindNextChangeNotification(change).is_err() { return }
        }
    }
}

/// What Windows draws behind the window, and whether its own parts are dark or light.
fn backdrop(hwnd: HWND, theme: &Theme) {
    let dark = dialog::is_dark(theme);
    dialog::dark_menus(dark);
    let set = |attribute, value: u32| unsafe { let _ = DwmSetWindowAttribute(hwnd, attribute, &value as *const u32 as _, 4); };
    // the whole window, but counted from the bottom: with a top edge Windows shows its own buttons through ours
    let everywhere = MARGINS { cyBottomHeight: i16::MAX as i32, ..Default::default() };
    let _ = unsafe { DwmExtendFrameIntoClientArea(hwnd, &everywhere) };
    set(DWMWA_USE_IMMERSIVE_DARK_MODE, dark as u32);
    set(DWMWA_SYSTEMBACKDROP_TYPE, theme.backdrop);
}

fn client(hwnd: HWND) -> (u32, u32) {
    let mut r = RECT::default();
    let _ = unsafe { GetClientRect(hwnd, &mut r) };
    (r.right as u32, r.bottom as u32)
}

/// How far a maximized window reaches past the screen's edge.
fn frame(hwnd: HWND) -> i32 {
    unsafe {
        let dpi = GetDpiForWindow(hwnd);
        GetSystemMetricsForDpi(SM_CYSIZEFRAME, dpi) + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi)
    }
}

/// Which part of the window a point is on, for the area that Windows calls the client's.
fn hit(hwnd: HWND, lp: LPARAM) -> u32 {
    let mut origin = POINT::default();
    let _ = unsafe { ClientToScreen(hwnd, &mut origin) };
    let (x, y) = (lp.0 as i16 as i32 - origin.x, (lp.0 >> 16) as i16 as i32 - origin.y);
    if y >= bar_height(hwnd) { return HTCLIENT }
    let zone = with_app(|app| app.zone((x, y))).flatten();
    match zone {
        Some(Zone::Button(i)) => [HTMINBUTTON, HTMAXBUTTON, HTCLOSE][i],
        _ if y < bar_height(hwnd) / 6 && !unsafe { IsZoomed(hwnd) }.as_bool() => HTTOP,
        Some(_) => HTCLIENT,
        None => HTCAPTION,
    }
}

fn bar_height(hwnd: HWND) -> i32 {
    (BAR * unsafe { GetDpiForWindow(hwnd) } as f32 / 96.0).round() as i32
}

/// Consoles are called after the path of their program until it says otherwise: its name is enough on a tab.
fn short_title(title: String) -> String {
    let path = std::path::Path::new(&title);
    let program = path.is_absolute() && path.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe"));
    path.file_stem().filter(|_| program).map(|name| name.to_string_lossy().into_owned()).unwrap_or(title)
}

fn no_shell(e: std::io::Error) -> String {
    format!("PowerShell did not start: {e}")
}

fn button(hit: u32) -> Option<usize> {
    [HTMINBUTTON, HTMAXBUTTON, HTCLOSE].iter().position(|b| *b == hit)
}

fn mods() -> Mods {
    let down = |k: VIRTUAL_KEY| unsafe { GetKeyState(k.0 as i32) } < 0;
    Mods { shift: down(VK_SHIFT), alt: down(VK_MENU), ctrl: down(VK_CONTROL) }
}

fn window_size(grid: (usize, usize), cell: (i32, i32)) -> WindowSize {
    WindowSize { num_cols: grid.0 as u16, num_lines: grid.1 as u16, cell_width: cell.0 as u16, cell_height: cell.1 as u16 }
}

fn message(hwnd: HWND, text: &str) {
    dialog::ask(hwnd, &theme(), text, &["OK"], 0);
}

/// OK or Cancel; `default` is the one Enter presses.
fn confirm(hwnd: HWND, text: &str, default: usize) -> bool {
    dialog::ask(hwnd, &theme(), text, &["OK", "Cancel"], default) == Some(0)
}

/// The theme as the file has it now.
fn theme() -> Theme {
    Theme::parse(&std::fs::read_to_string(theme_path()).unwrap_or_default())
}

/// A full path in System32, so nothing of the same name elsewhere can be started instead.
fn system_file(name: &str) -> String {
    let mut buffer = [0u16; 260];
    let n = unsafe { GetSystemDirectoryW(Some(&mut buffer)) } as usize;
    format!("{}\\{name}", String::from_utf16_lossy(&buffer[..n]))
}

/// Another program may hold the clipboard for a moment.
fn open_clipboard(hwnd: HWND) -> Result<()> {
    let mut opened = Ok(());
    for _ in 0..5 {
        opened = unsafe { OpenClipboard(Some(hwnd)) };
        if opened.is_ok() { break }
        std::thread::sleep(Duration::from_millis(10));
    }
    opened
}

fn clipboard(hwnd: HWND) -> Option<String> {
    open_clipboard(hwnd).ok()?;
    let text = unsafe {
        GetClipboardData(CF_UNICODETEXT.0 as u32).ok().and_then(|h| {
            let memory = HGLOBAL(h.0);
            let p = GlobalLock(memory) as *const u16;
            if p.is_null() { return None }
            let units = std::slice::from_raw_parts(p, GlobalSize(memory) / 2);
            let text = String::from_utf16_lossy(units.split(|u| *u == 0).next().unwrap_or_default());
            let _ = GlobalUnlock(memory);
            Some(text)
        })
    };
    let _ = unsafe { CloseClipboard() };
    text
}

fn set_clipboard(hwnd: HWND, text: &str) -> Result<()> {
    let units: Vec<u16> = text.encode_utf16().chain([0]).collect();
    open_clipboard(hwnd)?;
    let done = unsafe {
        (|| {
            EmptyClipboard()?;
            let memory = GlobalAlloc(GMEM_MOVEABLE, units.len() * 2)?;
            let p = GlobalLock(memory) as *mut u16;
            if p.is_null() { return Err(windows::core::Error::from_thread()) }
            std::ptr::copy_nonoverlapping(units.as_ptr(), p, units.len());
            let _ = GlobalUnlock(memory);
            SetClipboardData(CF_UNICODETEXT.0 as u32, Some(HANDLE(memory.0)))?;
            Ok(())
        })()
    };
    let _ = unsafe { CloseClipboard() };
    done
}
