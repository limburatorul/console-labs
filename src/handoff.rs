//! Being Windows' default terminal. A console program started from anywhere gets a console from Windows, which hands
//! it to the terminal chosen in the registry. The way there is Windows Terminal's: its OpenConsole.exe takes the console
//! over and asks the terminal, through COM, for pipes to talk through (ITerminalHandoff3 in Microsoft's sources, MIT).

#![allow(clippy::too_many_arguments)] // Microsoft's, in the interface

use std::cell::RefCell;
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, IntoRawHandle, OwnedHandle};
use std::sync::Arc;

use alacritty_terminal::event::{OnResize, WindowSize};
use alacritty_terminal::tty::{self, ChildEvent, EventedPty, EventedReadWrite};
use polling::{Event, PollMode, Poller};
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Console::{COORD, HPCON};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::System::Pipes::CreatePipe;
use windows::Win32::System::Registry::*;
use windows::Win32::System::Threading::{GetCurrentProcess, GetCurrentThreadId, INFINITE, WaitForSingleObject};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

/// How COM starts this program when a console is waiting; packaging/ConsoleLabs.iss registers it.
pub const SERVE: &str = "--console";
const OURS: GUID = GUID::from_u128(0x4d0c9e52_8b7a_4f3e_a1d6_2c95e07b83f4);
const CLASS: PCWSTR = w!(r"CLSID\{4D0C9E52-8B7A-4F3E-A1D6-2C95E07B83F4}\LocalServer32");
const TERMINAL: &str = "{4D0C9E52-8B7A-4F3E-A1D6-2C95E07B83F4}";
/// Windows Terminal's OpenConsole.exe.
const CONSOLE: &str = "{2EACA947-7F5F-4CFA-BA87-8F7FBEEFBE69}";
const STARTUP: PCWSTR = w!(r"Console\%%Startup");

/// The choice made before this one, to put back; the uninstaller reads it as well.
const BEFORE: PCWSTR = w!(r"Software\ProtagonistLabs\Console Labs");
const CHOICE: [PCWSTR; 2] = [w!("DelegationConsole"), w!("DelegationTerminal")];

/// A GUID in the registry, with its braces.
fn read(key: PCWSTR, name: PCWSTR) -> Option<String> {
    let mut value = [0u16; 64];
    let mut size = size_of_val(&value) as u32;
    unsafe { RegGetValueW(HKEY_CURRENT_USER, key, name, RRF_RT_REG_SZ, None, Some(value.as_mut_ptr() as _), Some(&mut size)) }.ok().ok()?;
    Some(String::from_utf16_lossy(&value).trim_end_matches('\0').into())
}

fn write(key: PCWSTR, name: PCWSTR, value: Option<&str>) -> Result<()> {
    unsafe {
        let Some(value) = value.map(HSTRING::from) else {
            let gone = RegDeleteKeyValueW(HKEY_CURRENT_USER, key, name);
            return if gone == ERROR_FILE_NOT_FOUND { Ok(()) } else { gone.ok() };
        };
        RegSetKeyValueW(HKEY_CURRENT_USER, key, name, REG_SZ.0, Some(value.as_ptr() as _), (value.len() as u32 + 1) * 2).ok()
    }
}

fn is_default() -> bool {
    read(STARTUP, CHOICE[1]).is_some_and(|id| id.eq_ignore_ascii_case(TERMINAL))
}

/// Whether this is the default terminal; none when it cannot be, since only the installer tells COM about it.
pub fn state() -> Option<bool> {
    unsafe { RegGetValueW(HKEY_CLASSES_ROOT, CLASS, None, RRF_RT_REG_SZ, None, None, None) }.is_ok().then(is_default)
}

/// Makes this the default terminal, or puts the choice from before back.
pub fn toggle() -> Result<()> {
    let on = is_default();
    for (name, ours) in CHOICE.into_iter().zip([CONSOLE, TERMINAL]) {
        if on {
            write(STARTUP, name, read(BEFORE, name).as_deref())?;
        } else {
            write(BEFORE, name, read(STARTUP, name).as_deref())?;
            write(STARTUP, name, Some(ours))?;
        }
    }
    Ok(())
}

/// TERMINAL_STARTUP_INFO: how the program was meant to be shown.
#[repr(C)]
struct Startup {
    title: *const u16,
    icon: *const u16,
    icon_index: i32,
    x: u32,
    y: u32,
    x_size: u32,
    y_size: u32,
    x_chars: u32,
    y_chars: u32,
    fill: u32,
    flags: u32,
    show: u16,
}

#[interface("6F23DA90-15C5-4203-9DB0-64E73F1B1B00")]
unsafe trait ITerminalHandoff3: IUnknown {
    unsafe fn establish_pty_handoff(
        &self, input: *mut HANDLE, output: *mut HANDLE, signal: HANDLE, reference: HANDLE, server: HANDLE, client: HANDLE, startup: *const Startup,
    ) -> HRESULT;
}

/// A console that was handed over, with a program already waiting in it.
pub struct Client {
    pub title: String,
    pub show: SHOW_WINDOW_CMD,
    /// The program: its console closes with it.
    process: OwnedHandle,
    console: Console,
    reader: OwnedHandle,
    writer: OwnedHandle,
}

impl Client {
    /// Calls when the program ends.
    pub fn on_end(&self, over: impl FnOnce() + Send + 'static) -> io::Result<()> {
        let process = self.process.try_clone()?;
        std::thread::spawn(move || {
            unsafe { WaitForSingleObject(handle(&process), INFINITE) };
            over();
        });
        Ok(())
    }

    /// Starts reading.
    pub fn open(self) -> Pty {
        unsafe {
            Pty {
                console: self.console,
                reader: Reader::new(FromRawHandle::from_raw_handle(self.reader.into_raw_handle()), CAPACITY),
                writer: Writer::new(FromRawHandle::from_raw_handle(self.writer.into_raw_handle()), CAPACITY),
            }
        }
    }
}

thread_local! {
    static CAME: RefCell<Option<Client>> = const { RefCell::new(None) };
}

// not agile: COM would call on a thread of its own, and `wait` would not see what came
#[implement(ITerminalHandoff3, Agile = false)]
struct Door;

impl ITerminalHandoff3_Impl for Door_Impl {
    unsafe fn establish_pty_handoff(
        &self, input: *mut HANDLE, output: *mut HANDLE, signal: HANDLE, reference: HANDLE, server: HANDLE, client: HANDLE, startup: *const Startup,
    ) -> HRESULT {
        if input.is_null() || output.is_null() || startup.is_null() { return E_INVALIDARG }
        let take = || -> Result<()> {
            unsafe {
                // the handles belong to COM and go away after this call
                let (signal, reference, server, process) = (copy(signal)?, copy(reference)?, copy(server)?, copy(client)?);
                let (their_input, writer) = pipe()?;
                let (reader, their_output) = pipe()?;
                let api = Api::load()?;
                let mut console = HPCON::default();
                (api.pack)(handle(&server), handle(&reference), handle(&signal), &mut console).ok()?;
                std::mem::forget((signal, reference, server)); // the console's now
                let startup = &*startup;
                let title = if startup.title.is_null() { String::new() } else { PCWSTR(startup.title).to_string().unwrap_or_default() };
                let show = if startup.flags & STARTF_USESHOWWINDOW != 0 { SHOW_WINDOW_CMD(startup.show as i32) } else { SW_SHOWNORMAL };
                CAME.set(Some(Client { title, show, process, console: Console(console, api), reader, writer }));
                *input = HANDLE(their_input.into_raw_handle());
                *output = HANDLE(their_output.into_raw_handle());
                PostThreadMessageW(GetCurrentThreadId(), WM_NULL, WPARAM(0), LPARAM(0)) // so that `wait` looks
            }
        };
        take().into()
    }
}

/// STARTF_USESHOWWINDOW.
const STARTF_USESHOWWINDOW: u32 = 1;

fn handle(owned: &OwnedHandle) -> HANDLE {
    HANDLE(owned.as_raw_handle())
}

unsafe fn copy(from: HANDLE) -> Result<OwnedHandle> {
    let mut to = HANDLE::default();
    unsafe {
        DuplicateHandle(GetCurrentProcess(), from, GetCurrentProcess(), &mut to, 0, false, DUPLICATE_SAME_ACCESS)?;
        Ok(OwnedHandle::from_raw_handle(to.0))
    }
}

/// The end to read from and the end to write to.
unsafe fn pipe() -> Result<(OwnedHandle, OwnedHandle)> {
    let (mut read, mut write) = (HANDLE::default(), HANDLE::default());
    unsafe {
        CreatePipe(&mut read, &mut write, None, 128 * 1024)?;
        Ok((OwnedHandle::from_raw_handle(read.0), OwnedHandle::from_raw_handle(write.0)))
    }
}

#[implement(IClassFactory)]
struct Factory;

impl IClassFactory_Impl for Factory_Impl {
    fn CreateInstance(&self, outer: Ref<IUnknown>, id: *const GUID, object: *mut *mut core::ffi::c_void) -> Result<()> {
        if outer.is_some() { return Err(CLASS_E_NOAGGREGATION.into()) }
        let door: ITerminalHandoff3 = Door.into();
        unsafe { door.query(id, object) }.ok()
    }

    fn LockServer(&self, _: BOOL) -> Result<()> {
        Ok(())
    }
}

/// Waits for the console COM started this program for; none when nobody comes with one.
pub fn wait() -> Result<Option<Client>> {
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let factory: IClassFactory = Factory.into();
        // one console for each copy of the program, as each has one window
        let door = CoRegisterClassObject(&OURS, &factory, CLSCTX_LOCAL_SERVER, REGCLS_SINGLEUSE)?;
        let timer = SetTimer(None, 0, 30_000, None);
        let mut msg = MSG::default();
        while CAME.with_borrow(Option::is_none) && GetMessageW(&mut msg, None, 0, 0).as_bool() {
            if msg.message == WM_TIMER && msg.wParam.0 == timer { break }
            DispatchMessageW(&msg);
        }
        KillTimer(None, timer)?;
        CoRevokeClassObject(door)?;
    }
    Ok(CAME.take())
}

/// The part of conpty.dll that looks after a console somebody else opened.
#[derive(Clone, Copy)]
struct Api {
    pack: unsafe extern "system" fn(HANDLE, HANDLE, HANDLE, *mut HPCON) -> HRESULT,
    resize: unsafe extern "system" fn(HPCON, COORD) -> HRESULT,
    close: unsafe extern "system" fn(HPCON),
}

impl Api {
    fn load() -> Result<Api> {
        unsafe {
            let library = LoadLibraryW(w!("conpty.dll"))?;
            let find = |name| GetProcAddress(library, name).ok_or_else(Error::from_thread);
            // as declared in Microsoft's conpty-static.h, and in `Api`
            #[allow(clippy::missing_transmute_annotations)]
            Ok(Api {
                pack: std::mem::transmute(find(s!("ConptyPackPseudoConsole"))?),
                resize: std::mem::transmute(find(s!("ConptyResizePseudoConsole"))?),
                close: std::mem::transmute(find(s!("ConptyClosePseudoConsole"))?),
            })
        }
    }
}

struct Console(HPCON, Api);

impl Drop for Console {
    fn drop(&mut self) {
        unsafe { (self.1.close)(self.0) }
    }
}

type Reader = <tty::Pty as EventedReadWrite>::Reader;
type Writer = <tty::Pty as EventedReadWrite>::Writer;
const CAPACITY: usize = 1024 * 1024;

/// The console for the engine. The fields are dropped in order: closing the console waits for its last output, so the
/// reader has to be there still.
pub struct Pty {
    console: Console,
    reader: Reader,
    writer: Writer,
}

// the console's handle may be used from any thread
unsafe impl Send for Pty {}

impl EventedReadWrite for Pty {
    type Reader = Reader;
    type Writer = Writer;

    unsafe fn register(&mut self, poll: &Arc<Poller>, interest: Event, mode: PollMode) -> io::Result<()> {
        self.reregister(poll, interest, mode)
    }

    fn reregister(&mut self, poll: &Arc<Poller>, mut interest: Event, mode: PollMode) -> io::Result<()> {
        interest.key = tty::PTY_READ_WRITE_TOKEN;
        self.writer.register(poll, interest, mode);
        self.reader.register(poll, interest, mode);
        Ok(())
    }

    fn deregister(&mut self, _: &Arc<Poller>) -> io::Result<()> {
        self.writer.deregister();
        self.reader.deregister();
        Ok(())
    }

    fn reader(&mut self) -> &mut Reader { &mut self.reader }
    fn writer(&mut self) -> &mut Writer { &mut self.writer }
}

/// `Client::on_end` tells when the program is over.
impl EventedPty for Pty {
    fn next_child_event(&mut self) -> Option<ChildEvent> { None }
}

impl OnResize for Pty {
    fn on_resize(&mut self, size: WindowSize) {
        // fails only when the console is already gone
        let _ = unsafe { (self.console.1.resize)(self.console.0, COORD { X: size.num_cols as i16, Y: size.num_lines as i16 }) };
    }
}
