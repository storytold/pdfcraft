//! The File Explorer preview handler: an in-process COM server exporting `DllGetClassObject`
//! and `DllCanUnloadNow`, whose one class implements `IInitializeWithStream` (Explorer hands it
//! the file as a stream), `IObjectWithSite` (the host's frame, which gets the keystrokes the
//! preview doesn't use), `IOleWindow` (the host asks it for the preview's window), and
//! `IPreviewHandler` (it draws the first page into
//! the preview pane).
//!
//! The page is shown in a child window of the host's preview pane that this handler owns: it
//! repaints itself on every `WM_PAINT`, so the preview survives the host redrawing its own window
//! (a dismissed security prompt, a resize, the pane being uncovered).
//!
//! Explorer hosts preview handlers in a separate surrogate process; this still never panics across
//! the COM boundary (`catch_unwind` on every entry). Failures return `E_FAIL`; a page that can't be
//! drawn, or takes too long, leaves a short notice in the pane.
//!
//! `unsafe` is confined to this module: exported functions dereference COM pointers, and the
//! preview window is created and painted through Win32.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::{MAX_RENDER_TIME, PreviewBitmap, render_page_until};
use windows::Win32::Foundation::{
    CLASS_E_CLASSNOTAVAILABLE, CLASS_E_NOAGGREGATION, COLORREF, E_FAIL, E_INVALIDARG, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, ERROR_ALREADY_INITIALIZED,
    HWND, LPARAM, LRESULT, RECT, S_FALSE, S_OK, WPARAM,
};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BeginPaint, CreateSolidBrush, DEFAULT_GUI_FONT, DIB_RGB_COLORS, DT_CENTER, DT_NOPREFIX, DT_WORDBREAK,
    DeleteObject, DrawFocusRect, DrawTextW, EndPaint, FillRect, GetStockObject, HDC, InvalidateRect, PAINTSTRUCT, SRCCOPY, SelectObject, SetBkMode,
    SetTextColor, StretchDIBits, TRANSPARENT,
};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, IClassFactory, IClassFactory_Impl, IStream, STATFLAG_NONAME, STATSTG};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Ole::{IObjectWithSite, IObjectWithSite_Impl, IOleWindow, IOleWindow_Impl};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetFocus, SetFocus};
use windows::Win32::UI::Shell::PropertiesSystem::{IInitializeWithStream, IInitializeWithStream_Impl};
use windows::Win32::UI::Shell::{IPreviewHandler, IPreviewHandler_Impl, IPreviewHandlerFrame};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect, GetMessageW, IDC_ARROW, KillTimer, LoadCursorW, MSG, MoveWindow,
    PM_NOREMOVE, PeekMessageW, PostThreadMessageW, RegisterClassW, SetParent, SetTimer, SetWindowTextW, TranslateMessage, WM_APP, WM_ERASEBKGND,
    WM_KEYFIRST, WM_KEYLAST, WM_KILLFOCUS, WM_NCDESTROY, WM_PAINT, WM_SETFOCUS, WM_TIMER, WNDCLASSW, WS_CHILD, WS_CLIPSIBLINGS, WS_EX_NOPARENTNOTIFY,
    WS_VISIBLE,
};
use windows_core::{AgileReference, BOOL, GUID, HRESULT, IUnknown, Interface, PCWSTR, Ref, implement, w};

/// The preview handler's class id, registered under `PdfCraft.Document\ShellEx` and PreviewHandlers.
pub const CLSID: GUID = GUID::from_u128(0xc31a5f44_7e02_4d9a_a1b3_8f2e6d4c0a91);

/// Files larger than this aren't read for a preview (the whole file is parsed in memory).
pub const MAX_FILE_BYTES: u64 = 64 << 20;

/// The window class of the handler's own preview window.
const PANE_CLASS: PCWSTR = w!("PdfCraftPreviewPane");

/// What the pane says, and is named for screen readers, when there is no page to show.
const NO_PREVIEW: PCWSTR = w!("PdfCraft can't show a preview of this file.");

/// The thread message that tells the preview thread to run its queued commands.
const RUN_COMMANDS: u32 = WM_APP + 1;

/// The timer a preview window runs while it waits for the host to give it a size.
const SIZE_TIMER: usize = 1;

/// One handler per previewed file. COM calls only record state and queue commands for the preview
/// thread, so the preview host never waits for a page to render or a window to paint.
#[implement(IInitializeWithStream, IObjectWithSite, IOleWindow, IPreviewHandler)]
struct Handler {
    id: u64,
    bytes: Mutex<Option<Arc<Vec<u8>>>>,
    host: Mutex<Option<isize>>,
    rect: Mutex<RECT>,
    /// The handler's own window, once the preview thread has created it.
    pane: Arc<Mutex<Option<isize>>>,
    shown: Mutex<bool>,
    /// Stops the rendering of the preview being shown; a new flag for every DoPreview.
    cancelled: Mutex<Arc<AtomicBool>>,
    /// The host's frame, offered the keystrokes the preview gets (Tab moves focus back out).
    frame: Mutex<Option<AgileReference<IPreviewHandlerFrame>>>,
}

impl Default for Handler {
    fn default() -> Self {
        static NEXT_ID: AtomicU64 = AtomicU64::new(1);
        Self {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            bytes: Mutex::default(),
            host: Mutex::default(),
            rect: Mutex::default(),
            pane: Arc::default(),
            shown: Mutex::default(),
            cancelled: Mutex::default(),
            frame: Mutex::default(),
        }
    }
}

impl Drop for Handler {
    fn drop(&mut self) {
        self.cancelled.get_mut().unwrap_or_else(|p| p.into_inner()).store(true, Ordering::Release);
        if *self.shown.get_mut().unwrap_or_else(|p| p.into_inner()) {
            let _ = send(Command::Close { id: self.id });
        }
    }
}

/// Work for the preview thread.
enum Command {
    Show {
        id: u64,
        host: isize,
        rect: RECT,
        bytes: Arc<Vec<u8>>,
        pane: Arc<Mutex<Option<isize>>>,
        frame: Option<AgileReference<IPreviewHandlerFrame>>,
        cancelled: Arc<AtomicBool>,
    },
    Resize {
        id: u64,
        rect: RECT,
    },
    /// The host moved the preview to another window (SetWindow while it is shown).
    Reparent {
        id: u64,
        host: isize,
        rect: RECT,
    },
    Focus {
        id: u64,
    },
    Close {
        id: u64,
    },
}

impl Command {
    fn id(&self) -> u64 {
        match self {
            Self::Show { id, .. } | Self::Resize { id, .. } | Self::Reparent { id, .. } | Self::Focus { id } | Self::Close { id } => *id,
        }
    }
}

/// The process's preview thread: it owns every preview window and runs their message loop.
struct PreviewThread {
    commands: Mutex<Sender<Command>>,
    thread_id: u32,
}

fn preview_thread() -> Option<&'static PreviewThread> {
    static THREAD: OnceLock<Option<PreviewThread>> = OnceLock::new();
    THREAD
        .get_or_init(|| {
            let (commands, inbox) = channel();
            let (ready, started) = channel();
            std::thread::Builder::new().name("pdfcraft-preview".into()).spawn(move || run_preview_thread(&inbox, &ready)).ok()?;
            let thread_id = started.recv_timeout(Duration::from_secs(5)).ok()?;
            Some(PreviewThread { commands: Mutex::new(commands), thread_id })
        })
        .as_ref()
}

/// Queues a command and wakes the preview thread.
fn send(command: Command) -> windows_core::Result<()> {
    let thread = preview_thread().ok_or(windows_core::Error::from(E_FAIL))?;
    thread.commands.lock().unwrap_or_else(|p| p.into_inner()).send(command).map_err(|_| windows_core::Error::from(E_FAIL))?;
    // SAFETY: posting a message without pointers to a thread that has a message queue.
    unsafe { PostThreadMessageW(thread.thread_id, RUN_COMMANDS, WPARAM(0), LPARAM(0)) }
}

fn run_preview_thread(inbox: &Receiver<Command>, ready: &Sender<u32>) {
    let mut msg = MSG::default();
    // SAFETY: PeekMessage creates this thread's message queue; GetCurrentThreadId has no inputs;
    // COM is initialised on this thread, which calls the host's frame through a proxy.
    let thread_id = unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
        GetCurrentThreadId()
    };
    if ready.send(thread_id).is_err() {
        return;
    }
    let mut panes: HashMap<u64, HWND> = HashMap::new();
    loop {
        // SAFETY: `msg` is a valid, writable MSG.
        let got = unsafe { GetMessageW(&mut msg, None, 0, 0) };
        if got.0 <= 0 {
            return;
        }
        if msg.hwnd.0.is_null() && msg.message == RUN_COMMANDS {
            let _ = catch_unwind(AssertUnwindSafe(|| run_commands(inbox, &mut panes)));
            continue;
        }
        if (WM_KEYFIRST..=WM_KEYLAST).contains(&msg.message) && catch_unwind(AssertUnwindSafe(|| host_took_key(&msg))).unwrap_or(false) {
            continue;
        }
        // SAFETY: dispatching a message this thread's queue returned.
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

/// Offers a key message for one of this thread's windows to the host's frame before anything
/// else sees it, as a low-integrity handler must ("Building Preview Handlers"): that is how Tab
/// moves the focus back out of the preview. True when the host took the key.
fn host_took_key(msg: &MSG) -> bool {
    let Some(frame) = PANES.with(|p| p.borrow().get(&pane_key(msg.hwnd)).and_then(|s| s.frame.clone())) else { return false };
    let Ok(frame) = frame.resolve() else { return false };
    // SAFETY: a live proxy to the host's frame and a valid MSG. The call goes through the vtable
    // because the generated wrapper folds S_FALSE (not taken) into Ok.
    unsafe { (frame.vtable().TranslateAccelerator)(frame.as_raw(), msg) == S_OK }
}

/// Runs the queued commands; of several resizes of one preview only the last is rendered.
fn run_commands(inbox: &Receiver<Command>, panes: &mut HashMap<u64, HWND>) {
    let commands: Vec<Command> = inbox.try_iter().collect();
    for (i, command) in commands.iter().enumerate() {
        if matches!(command, Command::Resize { .. })
            && commands.get(i + 1..).is_some_and(|later| later.iter().any(|c| c.id() == command.id() && !matches!(c, Command::Focus { .. })))
        {
            continue;
        }
        match command {
            Command::Show { id, host, rect, bytes, pane, frame, cancelled } => {
                if let Some(old) = panes.remove(id) {
                    destroy_pane(old);
                }
                // On failure the pane stays blank; the host has already returned from DoPreview.
                let state =
                    PaneState { host: *host, bytes: bytes.clone(), page: None, failed: false, frame: frame.clone(), cancelled: cancelled.clone() };
                if let Ok(created) = create_pane(state, *rect, pane) {
                    panes.insert(*id, created);
                }
            }
            Command::Resize { id, rect } => {
                if let Some(&pane) = panes.get(id) {
                    resize_pane(pane, *rect);
                }
            }
            Command::Reparent { id, host, rect } => {
                if let Some(&pane) = panes.get(id) {
                    reparent_pane(pane, HWND(*host as *mut c_void), *rect);
                }
            }
            Command::Focus { id } => {
                if let Some(&pane) = panes.get(id) {
                    // SAFETY: `pane` is a window this thread created.
                    unsafe {
                        let _ = SetFocus(Some(pane));
                    }
                }
            }
            Command::Close { id } => {
                if let Some(pane) = panes.remove(id) {
                    destroy_pane(pane);
                }
            }
        }
    }
}

/// What a preview window shows: its document, the page rendered at its size (none until the host
/// gives it one), and the host window it sits in.
struct PaneState {
    host: isize,
    bytes: Arc<Vec<u8>>,
    page: Option<Arc<PreviewBitmap>>,
    /// The page could not be drawn: the pane shows [`NO_PREVIEW`] unless it has an earlier page.
    failed: bool,
    frame: Option<AgileReference<IPreviewHandlerFrame>>,
    cancelled: Arc<AtomicBool>,
}

thread_local! {
    /// The preview thread's windows, by handle; read by [`pane_proc`].
    static PANES: RefCell<HashMap<isize, PaneState>> = RefCell::new(HashMap::new());
}

fn pane_key(hwnd: HWND) -> isize {
    hwnd.0 as isize
}

/// Registers [`PANE_CLASS`] once per process.
fn register_pane_class() -> windows_core::Result<()> {
    static REGISTERED: OnceLock<bool> = OnceLock::new();
    let ok = *REGISTERED.get_or_init(|| {
        // SAFETY: the class name is a static wide string, and `pane_proc` lives as long as the DLL,
        // which never unloads (`DllCanUnloadNow` returns S_FALSE).
        unsafe {
            let Ok(module) = GetModuleHandleW(None) else { return false };
            let class = WNDCLASSW {
                lpfnWndProc: Some(pane_proc),
                hInstance: module.into(),
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                lpszClassName: PANE_CLASS,
                ..Default::default()
            };
            RegisterClassW(&class) != 0
        }
    });
    if ok { Ok(()) } else { Err(E_FAIL.into()) }
}

/// Creates a preview window in `state.host` (on the preview thread) and renders the page if it has a size.
/// `slot` receives the window as soon as it exists, before the page is rendered, so QueryFocus
/// reports it while rendering is under way.
fn create_pane(state: PaneState, mut rect: RECT, slot: &Mutex<Option<isize>>) -> windows_core::Result<HWND> {
    let host = HWND(state.host as *mut c_void);
    if rect_size(&rect).is_err() {
        // File Explorer hands over an empty rectangle and sizes its pane only after DoPreview;
        // take the host's size if it already has one.
        let mut client = RECT::default();
        // SAFETY: `host` is the window the preview host gave us; `client` is writable.
        if unsafe { GetClientRect(host, &mut client) }.is_ok() && rect_size(&client).is_ok() {
            rect = client;
        }
    }
    register_pane_class()?;
    let w = rect.right.saturating_sub(rect.left).max(0);
    let h = rect.bottom.saturating_sub(rect.top).max(0);
    // SAFETY: `host` is the preview host's window; the class is registered.
    let pane = unsafe {
        let module = GetModuleHandleW(None)?;
        CreateWindowExW(
            WS_EX_NOPARENTNOTIFY,
            PANE_CLASS,
            w!(""),
            WS_CHILD | WS_VISIBLE | WS_CLIPSIBLINGS,
            rect.left,
            rect.top,
            w,
            h,
            Some(host),
            None,
            Some(module.into()),
            None,
        )?
    };
    PANES.with(|p| p.borrow_mut().insert(pane_key(pane), state));
    *slot.lock().unwrap_or_else(|p| p.into_inner()) = Some(pane_key(pane));
    match rect_size(&rect) {
        Ok((w, h)) => show_page(pane, w, h),
        // SAFETY: `pane` is the window just created on this thread.
        Err(_) => unsafe {
            let _ = SetTimer(Some(pane), SIZE_TIMER, 200, None);
        },
    }
    Ok(pane)
}

/// Moves a preview window into another host window and fits it to `rect` (or, if empty, to the
/// host), so a host that changes windows keeps the page without a new DoPreview.
fn reparent_pane(pane: HWND, host: HWND, mut rect: RECT) {
    // SAFETY: `pane` is a window this thread created; `host` is the window the preview host gave us.
    unsafe {
        let _ = SetParent(pane, Some(host));
    }
    PANES.with(|p| {
        if let Some(state) = p.borrow_mut().get_mut(&pane_key(pane)) {
            state.host = host.0 as isize;
        }
    });
    if rect_size(&rect).is_err() {
        let mut client = RECT::default();
        // SAFETY: `host` is the preview host's window; `client` is writable.
        if unsafe { GetClientRect(host, &mut client) }.is_ok() {
            rect = client;
        }
    }
    if rect_size(&rect).is_err() {
        // The new host has no size yet either: follow it until it has one, as a new pane does.
        // SAFETY: `pane` is a window this thread created.
        unsafe {
            let _ = SetTimer(Some(pane), SIZE_TIMER, 200, None);
        }
        return;
    }
    resize_pane(pane, rect);
}

fn resize_pane(pane: HWND, rect: RECT) {
    let Ok((w, h)) = rect_size(&rect) else { return };
    // SAFETY: `pane` is a window this thread created.
    unsafe {
        let _ = MoveWindow(pane, rect.left, rect.top, w as i32, h as i32, true);
        let _ = KillTimer(Some(pane), SIZE_TIMER);
    }
    show_page(pane, w, h);
}

fn destroy_pane(pane: HWND) {
    // SAFETY: `pane` is a window this thread created; WM_NCDESTROY drops its state.
    unsafe {
        let _ = DestroyWindow(pane);
    }
}

/// The preview window's procedure: paints its page on white and forgets it when destroyed.
extern "system" fn pane_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        // The whole client area is painted in WM_PAINT; erasing first would flicker.
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            let _ = catch_unwind(AssertUnwindSafe(|| paint_pane(hwnd)));
            LRESULT(0)
        }
        WM_TIMER if wparam.0 == SIZE_TIMER => {
            let _ = catch_unwind(AssertUnwindSafe(|| follow_host_size(hwnd)));
            LRESULT(0)
        }
        // The focus rectangle comes and goes with the keyboard focus (Tab lands here).
        WM_SETFOCUS | WM_KILLFOCUS => {
            // SAFETY: `hwnd` is a window this thread created.
            unsafe {
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            LRESULT(0)
        }
        WM_NCDESTROY => {
            PANES.with(|p| p.borrow_mut().remove(&pane_key(hwnd)));
            // SAFETY: forwarding the message the system sent to this window.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        // SAFETY: forwarding the message the system sent to this window.
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

/// While the preview has no size yet, takes the host window's size once it has one.
fn follow_host_size(pane: HWND) {
    let Some(host) = PANES.with(|p| p.borrow().get(&pane_key(pane)).map(|s| HWND(s.host as *mut c_void))) else { return };
    let mut client = RECT::default();
    // SAFETY: `host` is the window the preview host gave us; `client` is writable.
    if unsafe { GetClientRect(host, &mut client) }.is_err() || rect_size(&client).is_err() {
        return;
    }
    resize_pane(pane, client);
}

/// Renders the first page into `w × h` for `pane` and has it repainted.
fn show_page(pane: HWND, w: u32, h: u32) {
    let Some((bytes, cancelled)) = PANES.with(|p| p.borrow().get(&pane_key(pane)).map(|s| (s.bytes.clone(), s.cancelled.clone()))) else { return };
    let page = render_page_until(bytes, w, h, &cancelled, MAX_RENDER_TIME).ok();
    let blank = PANES.with(|p| {
        p.borrow_mut().get_mut(&pane_key(pane)).is_some_and(|state| {
            state.failed = page.is_none();
            if let Some(page) = page {
                state.page = Some(Arc::new(page));
            }
            state.page.is_none()
        })
    });
    // SAFETY: `pane` is a window this thread created; the text is a static wide string.
    unsafe {
        let _ = SetWindowTextW(pane, if blank { NO_PREVIEW } else { w!("") });
        let _ = InvalidateRect(Some(pane), None, false);
    }
}

/// Handles `WM_PAINT`: white background, the page letterboxed and centred.
fn paint_pane(hwnd: HWND) {
    let (page, failed) = PANES.with(|p| p.borrow().get(&pane_key(hwnd)).map(|s| (s.page.clone(), s.failed))).unwrap_or_default();
    let mut ps = PAINTSTRUCT::default();
    let mut client = RECT::default();
    // SAFETY: `hwnd` is the window this message is for; BeginPaint is paired with EndPaint.
    unsafe {
        let hdc = BeginPaint(hwnd, &mut ps);
        if !hdc.is_invalid() && GetClientRect(hwnd, &mut client).is_ok() {
            let _ = draw(hdc, &client, page.as_deref());
            if failed && page.is_none() {
                draw_notice(hdc, client);
            }
            if GetFocus() == hwnd {
                let _ = DrawFocusRect(hdc, &client);
            }
        }
        let _ = EndPaint(hwnd, &ps);
    }
}

/// Writes [`NO_PREVIEW`] in black across the upper part of the white pane.
fn draw_notice(hdc: HDC, mut area: RECT) {
    area.top += (area.bottom - area.top) / 3;
    // SAFETY: `hdc` is the paint DC BeginPaint returned; the stock font needs no release, and
    // DrawTextW gets a buffer of its own because its signature allows it to write there.
    unsafe {
        let mut text = NO_PREVIEW.as_wide().to_vec();
        let old = SelectObject(hdc, GetStockObject(DEFAULT_GUI_FONT));
        SetBkMode(hdc, TRANSPARENT);
        SetTextColor(hdc, COLORREF(0));
        DrawTextW(hdc, &mut text, &mut area, DT_CENTER | DT_WORDBREAK | DT_NOPREFIX);
        SelectObject(hdc, old);
    }
}

fn guarded<T>(f: impl FnOnce() -> windows_core::Result<T>) -> windows_core::Result<T> {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(result) => result,
        Err(_) => Err(E_FAIL.into()),
    }
}

/// Whether `bytes` start like a PDF file (a `%PDF-` header within the first kilobyte).
fn looks_like_pdf(bytes: &[u8]) -> bool {
    bytes.get(..bytes.len().min(1024)).is_some_and(|head| head.windows(5).any(|w| w == b"%PDF-"))
}

impl IInitializeWithStream_Impl for Handler_Impl {
    fn Initialize(&self, stream: Ref<IStream>, _mode: u32) -> windows_core::Result<()> {
        guarded(|| {
            let mut slot = self.bytes.lock().unwrap_or_else(|p| p.into_inner());
            if slot.is_some() {
                return Err(ERROR_ALREADY_INITIALIZED.to_hresult().into());
            }
            *slot = Some(Arc::new(read_all(stream.ok()?)?));
            Ok(())
        })
    }
}

impl IObjectWithSite_Impl for Handler_Impl {
    fn SetSite(&self, punksite: Ref<IUnknown>) -> windows_core::Result<()> {
        // The site is the host's frame; kept agile, since the preview thread offers it the keys.
        let frame = punksite.as_ref().and_then(|site| site.cast::<IPreviewHandlerFrame>().ok()).and_then(|f| AgileReference::new(&f).ok());
        *self.frame.lock().unwrap_or_else(|p| p.into_inner()) = frame;
        Ok(())
    }

    fn GetSite(&self, riid: *const GUID, ppvsite: *mut *mut c_void) -> windows_core::Result<()> {
        if ppvsite.is_null() {
            return Err(E_POINTER.into());
        }
        // SAFETY: non-null out-parameter, cleared before the site is asked.
        unsafe {
            *ppvsite = std::ptr::null_mut();
        }
        if riid.is_null() {
            return Err(E_POINTER.into());
        }
        // Only a site that is a frame is kept; without one there is no site to give (E_FAIL).
        let frame = self.frame.lock().unwrap_or_else(|p| p.into_inner()).as_ref().and_then(|f| f.resolve().ok());
        match frame {
            // SAFETY: non-null `riid` and `ppvsite` from the caller, as QueryInterface takes them.
            Some(frame) => unsafe { frame.query(riid, ppvsite) }.ok(),
            None => Err(E_FAIL.into()),
        }
    }
}

impl Handler_Impl {
    /// Asks the preview thread to close this preview's window, if it has one.
    fn close_preview(&self) {
        // The preview thread may still be rendering this page: the next preview shouldn't wait.
        self.cancelled.lock().unwrap_or_else(|p| p.into_inner()).store(true, Ordering::Release);
        let mut shown = self.shown.lock().unwrap_or_else(|p| p.into_inner());
        if *shown {
            let _ = send(Command::Close { id: self.id });
            *shown = false;
        }
        *self.pane.lock().unwrap_or_else(|p| p.into_inner()) = None;
    }
}

/// How long `IOleWindow::GetWindow` waits for the preview thread to create the pane after
/// `DoPreview` queued it: a host asks for the window right after the call returns.
const WINDOW_WAIT: Duration = Duration::from_millis(500);

/// A host may ask the handler for its window through `IOleWindow`, which "Building Preview
/// Handlers" (learn.microsoft.com) lists among a handler's interfaces; File Explorer on Windows 11
/// was not seen to call it.
impl IOleWindow_Impl for Handler_Impl {
    fn GetWindow(&self) -> windows_core::Result<HWND> {
        guarded(|| {
            let deadline = Instant::now() + WINDOW_WAIT;
            loop {
                if let Some(pane) = *self.pane.lock().unwrap_or_else(|p| p.into_inner()) {
                    return Ok(HWND(pane as *mut c_void));
                }
                // The pane exists only between DoPreview and Unload: waiting makes sense inside.
                if !*self.shown.lock().unwrap_or_else(|p| p.into_inner()) || Instant::now() >= deadline {
                    return Err(E_FAIL.into());
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        })
    }

    fn ContextSensitiveHelp(&self, _fentermode: BOOL) -> windows_core::Result<()> {
        Err(E_NOTIMPL.into())
    }
}

impl IPreviewHandler_Impl for Handler_Impl {
    fn SetWindow(&self, hwnd: HWND, prc: *const RECT) -> windows_core::Result<()> {
        if prc.is_null() {
            return Err(E_POINTER.into());
        }
        guarded(|| {
            let host = hwnd.0 as isize;
            let previous = self.host.lock().unwrap_or_else(|p| p.into_inner()).replace(host);
            // SAFETY: `prc` is non-null and, per the interface contract, points to a RECT.
            let rect = unsafe { *prc };
            *self.rect.lock().unwrap_or_else(|p| p.into_inner()) = rect;
            // While the preview is shown its window takes the new rectangle, and moves along to a new
            // host window, since a host need not call DoPreview again.
            if *self.shown.lock().unwrap_or_else(|p| p.into_inner()) {
                send(if previous == Some(host) { Command::Resize { id: self.id, rect } } else { Command::Reparent { id: self.id, host, rect } })?;
            }
            Ok(())
        })
    }

    fn SetRect(&self, prc: *const RECT) -> windows_core::Result<()> {
        if prc.is_null() {
            return Err(E_POINTER.into());
        }
        guarded(|| {
            // SAFETY: `prc` is non-null and, per the interface contract, points to a RECT.
            let rect = unsafe { *prc };
            *self.rect.lock().unwrap_or_else(|p| p.into_inner()) = rect;
            if *self.shown.lock().unwrap_or_else(|p| p.into_inner()) {
                send(Command::Resize { id: self.id, rect })?;
            }
            Ok(())
        })
    }

    fn DoPreview(&self) -> windows_core::Result<()> {
        guarded(|| {
            let bytes = self.bytes.lock().unwrap_or_else(|p| p.into_inner()).clone().ok_or(windows_core::Error::from(E_INVALIDARG))?;
            if !looks_like_pdf(&bytes) {
                return Err(E_FAIL.into());
            }
            let host = self.host.lock().unwrap_or_else(|p| p.into_inner()).ok_or(windows_core::Error::from(E_FAIL))?;
            let rect = *self.rect.lock().unwrap_or_else(|p| p.into_inner());
            let frame = self.frame.lock().unwrap_or_else(|p| p.into_inner()).clone();
            let cancelled = Arc::new(AtomicBool::new(false));
            std::mem::replace(&mut *self.cancelled.lock().unwrap_or_else(|p| p.into_inner()), cancelled.clone()).store(true, Ordering::Release);
            send(Command::Show { id: self.id, host, rect, bytes, pane: self.pane.clone(), frame, cancelled })?;
            *self.shown.lock().unwrap_or_else(|p| p.into_inner()) = true;
            Ok(())
        })
    }

    fn Unload(&self) -> windows_core::Result<()> {
        guarded(|| {
            self.close_preview();
            *self.bytes.lock().unwrap_or_else(|p| p.into_inner()) = None;
            *self.host.lock().unwrap_or_else(|p| p.into_inner()) = None;
            *self.rect.lock().unwrap_or_else(|p| p.into_inner()) = RECT::default();
            Ok(())
        })
    }

    fn SetFocus(&self) -> windows_core::Result<()> {
        guarded(|| if *self.shown.lock().unwrap_or_else(|p| p.into_inner()) { send(Command::Focus { id: self.id }) } else { Ok(()) })
    }

    fn QueryFocus(&self) -> windows_core::Result<HWND> {
        guarded(|| self.pane.lock().unwrap_or_else(|p| p.into_inner()).map(|p| HWND(p as *mut c_void)).ok_or(E_FAIL.into()))
    }

    fn TranslateAccelerator(&self, _pmsg: *const MSG) -> windows_core::Result<()> {
        Err(S_FALSE.into())
    }
}

fn rect_size(rect: &RECT) -> windows_core::Result<(u32, u32)> {
    let w = i64::from(rect.right) - i64::from(rect.left);
    let h = i64::from(rect.bottom) - i64::from(rect.top);
    if w <= 0 || h <= 0 {
        return Err(E_INVALIDARG.into());
    }
    let (Ok(w), Ok(h)) = (u32::try_from(w), u32::try_from(h)) else {
        return Err(E_OUTOFMEMORY.into());
    };
    Ok((w, h))
}

/// Reads the whole stream (up to [`MAX_FILE_BYTES`]).
fn read_all(stream: &IStream) -> windows_core::Result<Vec<u8>> {
    let mut stat = STATSTG::default();
    // SAFETY: `stat` is a valid, writable STATSTG; with STATFLAG_NONAME no name is allocated.
    // A stream that can't report its size is still read; the loop below enforces the limit.
    let size = if unsafe { stream.Stat(&mut stat, STATFLAG_NONAME) }.is_ok() { stat.cbSize } else { 0 };
    if size > MAX_FILE_BYTES {
        return Err(E_FAIL.into());
    }
    let size = usize::try_from(size).map_err(|_| windows_core::Error::from(E_OUTOFMEMORY))?;
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(size).map_err(|_| windows_core::Error::from(E_OUTOFMEMORY))?;
    let mut chunk = vec![0u8; 1 << 20];
    loop {
        let mut read = 0u32;
        // SAFETY: `chunk` is a writable buffer of exactly the length passed, and `read` a valid u32.
        let hr = unsafe { stream.Read(chunk.as_mut_ptr().cast(), chunk.len() as u32, Some(&mut read)) };
        hr.ok()?;
        let got = chunk.get(..read as usize).ok_or(windows_core::Error::from(E_FAIL))?;
        if bytes.len().saturating_add(got.len()) as u64 > MAX_FILE_BYTES {
            return Err(E_FAIL.into());
        }
        bytes.try_reserve(got.len()).map_err(|_| windows_core::Error::from(E_OUTOFMEMORY))?;
        bytes.extend_from_slice(got);
        if read == 0 || hr == S_FALSE {
            return Ok(bytes);
        }
    }
}

/// Fills `dest` with white and draws the page, if any, letterboxed and centred in it.
fn draw(hdc: HDC, dest: &RECT, page: Option<&PreviewBitmap>) -> windows_core::Result<()> {
    // SAFETY: `hdc` is the paint DC BeginPaint returned for this window.
    unsafe {
        let brush = CreateSolidBrush(COLORREF(0x00FFFFFF));
        if !brush.is_invalid() {
            let _ = FillRect(hdc, dest, brush);
            let _ = DeleteObject(brush.into());
        }
    }
    let Some(thumb) = page else { return Ok(()) };
    let (dest_w, dest_h) = rect_size(dest)?;
    let (Ok(tw), Ok(th)) = (i32::try_from(thumb.width), i32::try_from(thumb.height)) else {
        return Err(E_OUTOFMEMORY.into());
    };
    if tw <= 0 || th <= 0 {
        return Err(E_FAIL.into());
    }
    let scale = (dest_w as f32 / tw as f32).min(dest_h as f32 / th as f32);
    let draw_w = (tw as f32 * scale).round().clamp(1.0, dest_w as f32) as i32;
    let draw_h = (th as f32 * scale).round().clamp(1.0, dest_h as f32) as i32;
    let x = dest.left + (i32::try_from(dest_w).unwrap_or(0) - draw_w) / 2;
    let y = dest.top + (i32::try_from(dest_h).unwrap_or(0) - draw_h) / 2;

    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: tw,
            biHeight: -th,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    if thumb.bgra.len() != (tw as usize).saturating_mul(th as usize).saturating_mul(4) {
        return Err(E_FAIL.into());
    }
    // SAFETY: `hdc` is a valid paint DC, and `bgra` holds exactly `tw × th` 32-bit pixels (checked
    // above), as the top-down DIB header describes.
    let lines = unsafe { StretchDIBits(hdc, x, y, draw_w, draw_h, 0, 0, tw, th, Some(thumb.bgra.as_ptr().cast()), &info, DIB_RGB_COLORS, SRCCOPY) };
    if lines == 0 { Err(E_FAIL.into()) } else { Ok(()) }
}

#[implement(IClassFactory)]
struct Factory;

impl IClassFactory_Impl for Factory_Impl {
    fn CreateInstance(&self, outer: Ref<IUnknown>, riid: *const GUID, ppv: *mut *mut c_void) -> windows_core::Result<()> {
        if ppv.is_null() || riid.is_null() {
            return Err(E_POINTER.into());
        }
        // SAFETY: `ppv` is non-null and points to the caller's out-parameter.
        unsafe { *ppv = std::ptr::null_mut() };
        if outer.is_some() {
            return Err(CLASS_E_NOAGGREGATION.into());
        }
        guarded(|| {
            let handler: IUnknown = Handler::default().into();
            // SAFETY: `riid` and `ppv` are non-null and valid for the call (checked above).
            unsafe { handler.query(riid, ppv) }.ok()
        })
    }

    fn LockServer(&self, _lock: BOOL) -> windows_core::Result<()> {
        Ok(())
    }
}

/// COM entry point: the class factory for [`CLSID`].
///
/// # Safety
/// Called by COM with valid pointers (each is still checked for null).
#[unsafe(no_mangle)]
pub unsafe extern "system" fn DllGetClassObject(rclsid: *const GUID, riid: *const GUID, ppv: *mut *mut c_void) -> HRESULT {
    if rclsid.is_null() || riid.is_null() || ppv.is_null() {
        return E_POINTER;
    }
    match guarded(|| {
        // SAFETY: all three pointers are non-null and, per the COM contract, valid for this call.
        unsafe {
            *ppv = std::ptr::null_mut();
            if *rclsid != CLSID {
                return Err(CLASS_E_CLASSNOTAVAILABLE.into());
            }
            let factory: IClassFactory = Factory.into();
            factory.query(riid, ppv).ok()
        }
    }) {
        Ok(()) => HRESULT(0),
        Err(error) => error.code(),
    }
}

/// COM entry point. The DLL stays loaded for the life of the preview host process.
#[unsafe(no_mangle)]
pub extern "system" fn DllCanUnloadNow() -> HRESULT {
    S_FALSE
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
    use windows::Win32::UI::Input::KeyboardAndMouse::VK_TAB;
    use windows::Win32::UI::Shell::{IPreviewHandlerFrame_Impl, PREVIEWHANDLERFRAMEINFO, SHCreateMemStream};
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, HWND_MESSAGE, PostMessageW, WINDOW_EX_STYLE, WINDOW_STYLE, WM_KEYDOWN, WS_CHILD,
    };

    /// A child window under the message-only root: valid without an interactive desktop (CI).
    fn preview_host_window(width: i32, height: i32) -> windows_core::Result<HWND> {
        // SAFETY: a system class with static wide strings and no creation data.
        unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                windows::core::w!("STATIC"),
                windows::core::w!(""),
                WINDOW_STYLE(WS_CHILD.0),
                0,
                0,
                width,
                height,
                Some(HWND_MESSAGE),
                None,
                None,
                None,
            )
        }
    }

    fn pdf(w: u32, h: u32, content: &str) -> Vec<u8> {
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {w} {h}] /Contents 4 0 R >>"),
            format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len() + 1),
        ];
        let mut out = b"%PDF-1.7\n".to_vec();
        let mut offsets = Vec::new();
        for (i, o) in objects.iter().enumerate() {
            offsets.push(out.len());
            out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
        }
        let xref = out.len();
        out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
        for o in offsets {
            out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objects.len() + 1).as_bytes());
        out
    }

    #[test]
    fn explorer_gets_the_first_page_in_the_preview_pane() {
        // SAFETY: `factory` comes from DllGetClassObject for IClassFactory and is owned once by
        // `from_raw`; the host window lives until the end of the block.
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok();
            let mut factory: *mut c_void = std::ptr::null_mut();
            DllGetClassObject(&CLSID, &IClassFactory::IID, &mut factory).ok().unwrap();
            let factory = IClassFactory::from_raw(factory);
            let init: IInitializeWithStream = factory.CreateInstance(None).unwrap();
            let bytes = pdf(200, 100, "1 0 0 rg 0 0 100 100 re f");
            let stream = SHCreateMemStream(Some(&bytes)).unwrap();
            init.Initialize(&stream, 0).unwrap();
            let preview: IPreviewHandler = init.cast().unwrap();
            let hwnd = preview_host_window(320, 240).expect("a message-only host window for the preview pane");
            let rect = RECT { left: 0, top: 0, right: 320, bottom: 240 };
            preview.SetWindow(hwnd, &rect).unwrap();
            preview.DoPreview().unwrap();
            let smaller = RECT { left: 0, top: 0, right: 160, bottom: 120 };
            preview.SetRect(&smaller).unwrap();
            DestroyWindow(hwnd).unwrap();
        }
    }

    /// Pumps this thread's messages until `done` holds (the preview thread creates and sizes its
    /// window asynchronously, and a child of this thread's window needs this thread to answer).
    fn wait_until(mut done: impl FnMut() -> bool) -> bool {
        use windows::Win32::UI::WindowsAndMessaging::{PM_REMOVE, PeekMessageW};
        let end = std::time::Instant::now() + Duration::from_secs(10);
        let mut msg = MSG::default();
        while std::time::Instant::now() < end {
            // SAFETY: `msg` is a local MSG filled by PeekMessageW before it is used.
            unsafe {
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            if done() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        false
    }

    fn child_of(host: HWND) -> Option<HWND> {
        use windows::Win32::UI::WindowsAndMessaging::{GW_CHILD, GetWindow};
        // SAFETY: GetWindow only reads the window tree; an invalid handle returns an error.
        unsafe { GetWindow(host, GW_CHILD).ok() }
    }

    fn has_size(window: HWND) -> bool {
        let mut r = RECT::default();
        // SAFETY: `r` is a local RECT; an invalid handle returns an error.
        unsafe { GetClientRect(window, &mut r).is_ok() && r.right > r.left && r.bottom > r.top }
    }

    fn client_size(window: HWND) -> (i32, i32) {
        let mut r = RECT::default();
        // SAFETY: `r` is a local RECT; an invalid handle returns an error and leaves it empty.
        let _ = unsafe { GetClientRect(window, &mut r) };
        (r.right - r.left, r.bottom - r.top)
    }

    fn loaded_preview(content: &str) -> (IInitializeWithStream, IPreviewHandler) {
        loaded_file(&pdf(200, 100, content))
    }

    fn loaded_file(file: &[u8]) -> (IInitializeWithStream, IPreviewHandler) {
        // SAFETY: COM calls on interfaces this test owns, on this thread's apartment.
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok();
            let init: IInitializeWithStream = Handler::default().into();
            let stream = SHCreateMemStream(Some(file)).unwrap();
            init.Initialize(&stream, 0).unwrap();
            let preview: IPreviewHandler = init.cast().unwrap();
            (init, preview)
        }
    }

    /// The preview lives in a window of its own inside the host's, owned by the preview thread (so
    /// the host never waits for rendering or painting), and leaves the host when unloaded.
    #[test]
    fn the_preview_has_its_own_window_until_unloaded() {
        use windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;
        let (_init, preview) = loaded_preview("0 0 1 rg 0 0 50 50 re f");
        // SAFETY: COM calls on interfaces this test owns; the host window lives until the end.
        unsafe {
            let host = preview_host_window(320, 240).expect("a message-only host window for the preview pane");
            preview.SetWindow(host, &RECT { left: 0, top: 0, right: 320, bottom: 240 }).unwrap();
            assert!(child_of(host).is_none(), "no window before the preview is shown");
            preview.DoPreview().unwrap();
            assert!(wait_until(|| child_of(host).is_some() && preview.QueryFocus().is_ok()), "the preview's own window appears inside the host");
            let pane = child_of(host).unwrap();
            assert_ne!(GetWindowThreadProcessId(pane, None), GetCurrentThreadId(), "the window belongs to the preview thread");
            assert_eq!(preview.QueryFocus().unwrap(), pane);
            preview.Unload().unwrap();
            assert!(wait_until(|| child_of(host).is_none()), "the preview's window is gone after Unload");
            DestroyWindow(host).unwrap();
        }
    }

    /// Unloading stops a page that is still rendering, so it neither keeps the process busy nor
    /// holds up the next preview (the window goes only once the preview thread is free again).
    #[test]
    fn unloading_stops_a_page_that_is_still_rendering() {
        let (_init, preview) = loaded_file(&crate::tests::content_bomb(100));
        // SAFETY: COM calls on interfaces this test owns; the host window lives until the end.
        unsafe {
            let host = preview_host_window(320, 240).expect("a message-only host window for the preview pane");
            preview.SetWindow(host, &RECT { left: 0, top: 0, right: 320, bottom: 240 }).unwrap();
            preview.DoPreview().unwrap();
            assert!(wait_until(|| child_of(host).is_some()), "the pane is there before its page");
            let unloaded = Instant::now();
            preview.Unload().unwrap();
            assert!(wait_until(|| child_of(host).is_none()), "the pane is gone after Unload");
            assert!(unloaded.elapsed() < MAX_RENDER_TIME / 2, "stopped by Unload, not by the time limit");
            DestroyWindow(host).unwrap();
        }
    }

    /// A PDF without a page to draw says so instead of leaving a white pane.
    #[test]
    fn a_file_without_a_preview_says_so() {
        use windows::Win32::UI::WindowsAndMessaging::GetWindowTextLengthW;
        let (_init, preview) = loaded_file(b"%PDF-1.7\nnothing in here");
        // SAFETY: COM calls on interfaces this test owns; the host window lives until the end.
        unsafe {
            let host = preview_host_window(320, 240).expect("a message-only host window for the preview pane");
            preview.SetWindow(host, &RECT { left: 0, top: 0, right: 320, bottom: 240 }).unwrap();
            preview.DoPreview().unwrap();
            assert!(wait_until(|| child_of(host).is_some_and(|pane| GetWindowTextLengthW(pane) > 0)), "the pane carries the notice");
            preview.Unload().unwrap();
            DestroyWindow(host).unwrap();
        }
    }

    /// A host frame that records the keys the preview offers it and takes Tab, as Explorer does.
    #[implement(IPreviewHandlerFrame)]
    struct Frame {
        keys: Arc<Mutex<Vec<usize>>>,
    }

    impl IPreviewHandlerFrame_Impl for Frame_Impl {
        fn GetWindowContext(&self) -> windows_core::Result<PREVIEWHANDLERFRAMEINFO> {
            Err(E_NOTIMPL.into())
        }

        fn TranslateAccelerator(&self, pmsg: *const MSG) -> windows_core::Result<()> {
            // SAFETY: the preview passes a valid MSG.
            let msg = unsafe { *pmsg };
            self.keys.lock().unwrap().push(msg.wParam.0);
            if msg.wParam.0 == usize::from(VK_TAB.0) { Ok(()) } else { Err(S_FALSE.into()) }
        }
    }

    /// Keys that reach the preview's window are offered to the host's frame first, from the
    /// preview thread: Tab is the host's to move the focus back out of the pane.
    #[test]
    fn keys_in_the_preview_are_offered_to_the_host_frame_first() {
        let (_init, preview) = loaded_preview("0 0 1 rg 0 0 50 50 re f");
        let keys = Arc::new(Mutex::new(Vec::new()));
        let frame: IPreviewHandlerFrame = Frame { keys: keys.clone() }.into();
        // SAFETY: COM calls on interfaces this test owns; the host window lives until the end.
        unsafe {
            let site: IObjectWithSite = preview.cast().expect("the handler implements IObjectWithSite");
            site.SetSite(&frame.cast::<IUnknown>().unwrap()).unwrap();
            assert!(site.GetSite::<IPreviewHandlerFrame>().is_ok(), "the site set is the one given back");
            let host = preview_host_window(320, 240).expect("a message-only host window for the preview pane");
            preview.SetWindow(host, &RECT { left: 0, top: 0, right: 320, bottom: 240 }).unwrap();
            preview.DoPreview().unwrap();
            assert!(wait_until(|| child_of(host).is_some()), "the preview's own window appears inside the host");
            let pane = child_of(host).unwrap();
            PostMessageW(Some(pane), WM_KEYDOWN, WPARAM(usize::from(VK_TAB.0)), LPARAM(0)).unwrap();
            assert!(wait_until(|| keys.lock().unwrap().contains(&usize::from(VK_TAB.0))), "the frame saw the Tab key");
            preview.Unload().unwrap();
            assert!(wait_until(|| child_of(host).is_none()), "the preview's window is gone after Unload");
            DestroyWindow(host).unwrap();
        }
    }

    /// The host reaches the preview's window through `IOleWindow` as well, straight after
    /// DoPreview returns (the pane is created on the preview thread), and not before it is shown.
    #[test]
    fn the_host_gets_the_preview_window_through_iolewindow() {
        let (_init, preview) = loaded_preview("1 0 0 rg 0 0 50 50 re f");
        // SAFETY: COM calls on interfaces this test owns; the host window lives until the end.
        unsafe {
            let window: IOleWindow = preview.cast().expect("the handler implements IOleWindow");
            let host = preview_host_window(320, 240).expect("a message-only host window for the preview pane");
            preview.SetWindow(host, &RECT { left: 0, top: 0, right: 320, bottom: 240 }).unwrap();
            assert!(window.GetWindow().is_err(), "no window before the preview is shown");
            preview.DoPreview().unwrap();
            let pane = window.GetWindow().expect("the pane, as soon as the preview thread has created it");
            assert!(wait_until(|| child_of(host) == Some(pane)), "the window IOleWindow names is the pane inside the host");
            assert_eq!(preview.QueryFocus().unwrap(), pane);
            assert_eq!(window.ContextSensitiveHelp(false).unwrap_err().code(), E_NOTIMPL);
            preview.Unload().unwrap();
            assert!(wait_until(|| child_of(host).is_none()), "the preview's window is gone after Unload");
            assert!(window.GetWindow().is_err(), "no window after Unload");
            DestroyWindow(host).unwrap();
        }
    }

    /// File Explorer can pass an empty rectangle to SetWindow; the preview then fills the host.
    #[test]
    fn an_empty_rectangle_from_the_host_still_shows_the_page() {
        let (_init, preview) = loaded_preview("0 1 0 rg 0 0 50 50 re f");
        // SAFETY: COM calls on interfaces this test owns; the host window lives until the end.
        unsafe {
            let host = preview_host_window(320, 240).expect("a message-only host window for the preview pane");
            preview.SetWindow(host, &RECT::default()).unwrap();
            preview.DoPreview().unwrap();
            assert!(wait_until(|| child_of(host).is_some_and(has_size)), "the preview has a visible size");
            preview.Unload().unwrap();
            assert!(wait_until(|| child_of(host).is_none()));
            DestroyWindow(host).unwrap();
        }
    }

    /// File Explorer sizes its pane only after DoPreview succeeds: with no size at all, DoPreview
    /// still succeeds, and the size SetRect brings later reaches the preview's window.
    #[test]
    fn a_host_without_a_size_yet_gets_the_page_on_set_rect() {
        let (_init, preview) = loaded_preview("1 0 1 rg 0 0 50 50 re f");
        // SAFETY: COM calls on interfaces this test owns; the host window lives until the end.
        unsafe {
            let host = preview_host_window(0, 0).expect("a message-only host window without a size");
            preview.SetWindow(host, &RECT::default()).unwrap();
            preview.DoPreview().unwrap();
            assert!(wait_until(|| child_of(host).is_some()), "the preview's own window appears inside the host");
            preview.SetRect(&RECT { left: 0, top: 0, right: 300, bottom: 200 }).unwrap();
            assert!(wait_until(|| child_of(host).is_some_and(has_size)), "SetRect's size reached the preview");
            preview.Unload().unwrap();
            assert!(wait_until(|| child_of(host).is_none()));
            DestroyWindow(host).unwrap();
        }
    }

    /// SetRect, and SetWindow with the same host, move and resize the preview's window; neither
    /// makes a new one.
    #[test]
    fn the_pane_follows_set_rect_without_being_recreated() {
        let (_init, preview) = loaded_preview("1 0 0 rg 0 0 50 50 re f");
        // SAFETY: COM calls on interfaces this test owns; the host window lives until the end.
        unsafe {
            let host = preview_host_window(320, 240).expect("a message-only host window for the preview pane");
            preview.SetWindow(host, &RECT { left: 0, top: 0, right: 320, bottom: 240 }).unwrap();
            preview.DoPreview().unwrap();
            assert!(wait_until(|| child_of(host).is_some()));
            let pane = child_of(host).unwrap();
            preview.SetRect(&RECT { left: 0, top: 0, right: 160, bottom: 120 }).unwrap();
            assert!(wait_until(|| client_size(pane) == (160, 120)), "the window takes the smaller size");
            assert_eq!(child_of(host), Some(pane), "SetRect moves the window, it does not recreate it");
            preview.SetWindow(host, &RECT { left: 0, top: 0, right: 80, bottom: 60 }).unwrap();
            assert!(wait_until(|| client_size(pane) == (80, 60)), "SetWindow's rectangle applies to the shown window");
            assert_eq!(child_of(host), Some(pane), "the same host keeps the same window");
            preview.Unload().unwrap();
            assert!(wait_until(|| child_of(host).is_none()));
            DestroyWindow(host).unwrap();
        }
    }

    /// SetWindow with another host while the preview is shown moves its window there, at the new size.
    #[test]
    fn a_second_host_window_takes_the_pane_over() {
        let (_init, preview) = loaded_preview("0 0 1 rg 0 0 50 50 re f");
        // SAFETY: COM calls on interfaces this test owns; both host windows live until the end.
        unsafe {
            let first = preview_host_window(100, 100).expect("a first host window");
            let second = preview_host_window(200, 200).expect("a second host window");
            preview.SetWindow(first, &RECT { left: 0, top: 0, right: 100, bottom: 100 }).unwrap();
            preview.DoPreview().unwrap();
            assert!(wait_until(|| child_of(first).is_some()));
            let pane = child_of(first).unwrap();
            preview.SetWindow(second, &RECT { left: 0, top: 0, right: 200, bottom: 200 }).unwrap();
            assert!(wait_until(|| child_of(second) == Some(pane) && client_size(pane) == (200, 200)), "the window moved to the new host");
            assert!(child_of(first).is_none());
            preview.Unload().unwrap();
            assert!(wait_until(|| child_of(second).is_none()));
            let _ = DestroyWindow(first);
            let _ = DestroyWindow(second);
        }
    }

    /// A new host without a size yet gets the window, which takes the host's size once it has one.
    #[test]
    fn a_second_host_without_a_size_yet_gets_the_pane_when_it_has_one() {
        let (_init, preview) = loaded_preview("1 1 0 rg 0 0 50 50 re f");
        // SAFETY: COM calls on interfaces this test owns; both host windows live until the end.
        unsafe {
            let first = preview_host_window(100, 100).expect("a first host window");
            let second = preview_host_window(0, 0).expect("a second host window without a size");
            preview.SetWindow(first, &RECT { left: 0, top: 0, right: 100, bottom: 100 }).unwrap();
            preview.DoPreview().unwrap();
            assert!(wait_until(|| child_of(first).is_some()));
            let pane = child_of(first).unwrap();
            preview.SetWindow(second, &RECT::default()).unwrap();
            assert!(wait_until(|| child_of(second) == Some(pane)), "the window moved to the new host");
            MoveWindow(second, 0, 0, 200, 150, false).unwrap();
            assert!(wait_until(|| client_size(pane) == (200, 150)), "the window takes the host's size once it has one");
            preview.Unload().unwrap();
            assert!(wait_until(|| child_of(second).is_none()));
            let _ = DestroyWindow(first);
            let _ = DestroyWindow(second);
        }
    }

    /// A host that releases the handler without Unload still leaves no window behind.
    #[test]
    fn a_released_handler_takes_its_pane_with_it() {
        let (init, preview) = loaded_preview("0 1 1 rg 0 0 50 50 re f");
        // SAFETY: COM calls on interfaces this test owns; the host window lives until the end.
        unsafe {
            let host = preview_host_window(100, 100).expect("a message-only host window for the preview pane");
            preview.SetWindow(host, &RECT { left: 0, top: 0, right: 100, bottom: 100 }).unwrap();
            preview.DoPreview().unwrap();
            assert!(wait_until(|| child_of(host).is_some()));
            drop(preview);
            drop(init);
            assert!(wait_until(|| child_of(host).is_none()), "no Unload, but the last release destroys the window");
            let _ = DestroyWindow(host);
        }
    }

    /// The page is drawn letterboxed and centred on white (checked by pixel on a DIB section).
    #[test]
    fn the_pane_paints_the_page_on_white_paper() {
        use windows::Win32::Graphics::Gdi::{CreateCompatibleDC, CreateDIBSection, DeleteDC, GetPixel, SelectObject};
        let picture = PreviewBitmap { width: 2, height: 1, bgra: vec![0, 0, 255, 255, 0, 0, 255, 255] };
        // SAFETY: a memory DC and a DIB section created, used and released here; `bits` is filled
        // by CreateDIBSection and only used through the DC.
        let (red, white) = unsafe {
            let hdc = CreateCompatibleDC(None);
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: 40,
                    biHeight: -40,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut c_void = std::ptr::null_mut();
            let bitmap = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0).unwrap();
            let old = SelectObject(hdc, bitmap.into());
            draw(hdc, &RECT { left: 0, top: 0, right: 40, bottom: 40 }, Some(&picture)).unwrap();
            // A 2x1 picture in a 40x40 pane: 40x20, centred, rows 10..30.
            let red = GetPixel(hdc, 20, 20);
            let white = GetPixel(hdc, 20, 2);
            SelectObject(hdc, old);
            let _ = DeleteObject(bitmap.into());
            let _ = DeleteDC(hdc);
            (red, white)
        };
        assert_eq!(red.0 & 0x00FF_FFFF, 0x0000_00FF, "COLORREF is 0x00BBGGRR: red");
        assert_eq!(white.0 & 0x00FF_FFFF, 0x00FF_FFFF);
    }

    #[test]
    fn unreadable_files_fail_without_panicking() {
        // SAFETY: COM calls on interfaces this test owns; the host window lives until the end.
        unsafe {
            let init: IInitializeWithStream = Handler::default().into();
            let preview: IPreviewHandler = init.cast().unwrap();
            let stream = SHCreateMemStream(Some(b"not a PDF")).unwrap();
            init.Initialize(&stream, 0).unwrap();
            let hwnd = preview_host_window(64, 64).expect("a message-only host window for the preview pane");
            let rect = RECT { left: 0, top: 0, right: 64, bottom: 64 };
            preview.SetWindow(hwnd, &rect).unwrap();
            assert!(preview.DoPreview().is_err());
            let _ = DestroyWindow(hwnd);
        }
    }

    #[test]
    fn other_class_ids_are_refused() {
        // SAFETY: `out` is a local out-pointer that DllGetClassObject leaves null on failure.
        unsafe {
            let mut out: *mut c_void = std::ptr::null_mut();
            let other = GUID::from_u128(1);
            assert_eq!(DllGetClassObject(&other, &IClassFactory::IID, &mut out), CLASS_E_CLASSNOTAVAILABLE);
            assert!(out.is_null());
        }
        assert_eq!(DllCanUnloadNow(), S_FALSE);
    }

    #[test]
    fn com_guard_turns_an_escaped_panic_into_a_failure() {
        assert!(guarded(|| -> windows_core::Result<()> { panic!("synthetic COM failure") }).is_err());
    }
}
