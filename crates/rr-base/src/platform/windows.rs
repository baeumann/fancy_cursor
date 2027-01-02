//! Windows: one click-through layered window per render surface, composited by the desktop window manager.
//!
//! Layered windows with per-pixel alpha (`UpdateLayeredWindow`) are used on purpose instead of a GPU swap
//! chain: swap chains cannot reliably be transparent *and* click-through on every driver, which shows up as a
//! black or unclickable rectangle around the cursor.

use std::ffi::c_void;
use std::path::Path;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use rr_base::config;
use rr_core::Shared;
use rr_render::{Buttons, Rect, Surface};
use windows_sys::Win32::Foundation::{
    HINSTANCE, HWND, LPARAM, LRESULT, POINT, SIZE, SYSTEMTIME, WPARAM,
};
use windows_sys::Win32::Graphics::Dwm::DwmFlush;
use windows_sys::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, SelectObject, AC_SRC_ALPHA,
    AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS, HBITMAP, HDC,
    HGDIOBJ,
};
use windows_sys::Win32::Media::Audio::{PlaySoundW, SND_MEMORY, SND_NODEFAULT, SND_SYNC};
use windows_sys::Win32::Media::{timeBeginPeriod, timeEndPeriod};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::SystemInformation::GetLocalTime;
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentThread, ProcessPowerThrottling, SetProcessInformation,
    SetThreadPriority, PROCESS_POWER_THROTTLING_CURRENT_VERSION,
    PROCESS_POWER_THROTTLING_EXECUTION_SPEED, PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION,
    PROCESS_POWER_THROTTLING_STATE, THREAD_PRIORITY_ABOVE_NORMAL,
};
use windows_sys::Win32::UI::HiDpi::{
    GetDpiForSystem, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, RegisterHotKey, UnregisterHotKey, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, VK_F12,
    VK_LBUTTON, VK_MBUTTON, VK_RBUTTON,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetCursorPos,
    GetSystemMetrics, LoadCursorW, LoadIconW, LoadImageW, MessageBoxW, PeekMessageW,
    RegisterClassExW, SetWindowPos, ShowWindow, TranslateMessage, UpdateLayeredWindow,
    HWND_TOPMOST, IDC_ARROW, IMAGE_ICON, LR_SHARED, MB_ICONERROR, MB_OK, MSG, PM_REMOVE,
    SM_CMONITORS, SM_CXSMICON, SM_CXVIRTUALSCREEN, SM_CYSCREEN, SM_CYSMICON, SM_CYVIRTUALSCREEN,
    SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOOWNERZORDER,
    SWP_NOSIZE, SW_HIDE, SW_SHOWNOACTIVATE, ULW_ALPHA, WM_CLOSE, WM_ENDSESSION, WM_HOTKEY, WM_QUIT,
    WNDCLASSEXW, WS_EX_APPWINDOW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_MINIMIZEBOX, WS_POPUP, WS_SYSMENU,
};

use super::{scale_from_display, Backend};

/// Set by the window procedure (close from the taskbar, sign-out).
static QUIT: AtomicBool = AtomicBool::new(false);
const EXIT_HOTKEY_ID: i32 = 1;
/// The icon that `build.rs` puts into the program.
const ICON_ID: usize = 1;
/// Faster screens than this get every second refresh: about 180 frames a second at most.
const MIN_FRAME: Duration = Duration::from_micros(5_500);
/// Surface ids, bottom to top.
const LAYERS: [u8; 2] = [0, 1];

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_CLOSE => {
            QUIT.store(true, Ordering::SeqCst);
            0
        }
        WM_ENDSESSION if wparam != 0 => {
            QUIT.store(true, Ordering::SeqCst);
            0
        }
        // SAFETY: forwarding the unchanged arguments of this window procedure.
        _ => unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
    }
}

/// A layered window and the reusable bitmap it shows.
struct Layer {
    id: u8,
    hwnd: HWND,
    dc: HDC,
    bitmap: HBITMAP,
    previous: HGDIOBJ,
    bits: *mut u8,
    width: u32,
    height: u32,
    visible: bool,
}

impl Layer {
    fn new(id: u8, class: &[u16], instance: HINSTANCE) -> Result<Layer, String> {
        let title = wide("Rubber Ring overlay");
        // SAFETY: the class is registered, both strings are NUL-terminated and outlive the call.
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_LAYERED
                    | WS_EX_TRANSPARENT
                    | WS_EX_TOPMOST
                    | WS_EX_TOOLWINDOW
                    | WS_EX_NOACTIVATE,
                class.as_ptr(),
                title.as_ptr(),
                WS_POPUP,
                0,
                0,
                1,
                1,
                null_mut(),
                null_mut(),
                instance,
                null(),
            )
        };
        if hwnd.is_null() {
            return Err(format!(
                "Cannot create the overlay window: {}",
                std::io::Error::last_os_error()
            ));
        }
        // SAFETY: a null source DC creates a memory DC compatible with the screen.
        let dc = unsafe { CreateCompatibleDC(null_mut()) };
        if dc.is_null() {
            // SAFETY: the window was just created by this thread.
            unsafe { DestroyWindow(hwnd) };
            return Err("Cannot create a drawing context for the overlay.".into());
        }
        Ok(Layer {
            id,
            hwnd,
            dc,
            bitmap: null_mut(),
            previous: null_mut(),
            bits: null_mut(),
            width: 0,
            height: 0,
            visible: false,
        })
    }

    /// Makes the bitmap at least `width` x `height` (it only grows, so steady animation never allocates).
    fn reserve(&mut self, width: u32, height: u32) -> bool {
        if width <= self.width && height <= self.height {
            return true;
        }
        let width = width.max(self.width).next_multiple_of(128);
        let height = height.max(self.height).next_multiple_of(128);
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width as i32,
                biHeight: -(height as i32), // top-down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                // SAFETY: the remaining fields are plain integers for which zero means "default".
                ..unsafe { std::mem::zeroed() }
            },
            // SAFETY: an unused colour table entry.
            ..unsafe { std::mem::zeroed() }
        };
        let mut bits: *mut c_void = null_mut();
        // SAFETY: `info` describes a 32-bit DIB and `bits` receives its pixel pointer.
        let bitmap =
            unsafe { CreateDIBSection(self.dc, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0) };
        if bitmap.is_null() || bits.is_null() {
            return false;
        }
        self.release_bitmap();
        // SAFETY: both handles belong to this layer.
        self.previous = unsafe { SelectObject(self.dc, bitmap) };
        self.bitmap = bitmap;
        self.bits = bits.cast();
        self.width = width;
        self.height = height;
        true
    }

    fn release_bitmap(&mut self) {
        if !self.bitmap.is_null() {
            // SAFETY: restoring the original object before deleting the bitmap this layer selected.
            unsafe {
                SelectObject(self.dc, self.previous);
                DeleteObject(self.bitmap);
            }
            self.bitmap = null_mut();
            self.bits = null_mut();
            self.width = 0;
            self.height = 0;
        }
    }

    fn show(&mut self, surface: &Surface<'_>) {
        let (width, height) = (surface.width, surface.height);
        let row = width as usize * 4;
        if width == 0
            || height == 0
            || surface.pixels.len() < row * height as usize
            || !self.reserve(width, height)
        {
            self.hide();
            return;
        }
        let stride = self.width as usize * 4;
        for (y, source) in surface
            .pixels
            .chunks_exact(row)
            .take(height as usize)
            .enumerate()
        {
            // SAFETY: `reserve` guarantees `height` rows of at least `row` bytes in the bitmap.
            unsafe {
                std::ptr::copy_nonoverlapping(source.as_ptr(), self.bits.add(y * stride), row)
            };
        }
        let position = POINT {
            x: surface.x,
            y: surface.y,
        };
        let size = SIZE {
            cx: width as i32,
            cy: height as i32,
        };
        let origin = POINT { x: 0, y: 0 };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        // SAFETY: all pointers refer to locals that live for the call; `dc` holds the premultiplied bitmap.
        unsafe {
            UpdateLayeredWindow(
                self.hwnd,
                null_mut(),
                &position,
                &size,
                self.dc,
                &origin,
                0,
                &blend,
                ULW_ALPHA,
            );
        }
        if !self.visible {
            // SAFETY: the window belongs to this thread.
            unsafe { ShowWindow(self.hwnd, SW_SHOWNOACTIVATE) };
            self.visible = true;
            self.raise();
        }
    }

    fn hide(&mut self) {
        if self.visible {
            // SAFETY: the window belongs to this thread.
            unsafe { ShowWindow(self.hwnd, SW_HIDE) };
            self.visible = false;
        }
    }

    fn raise(&self) {
        // SAFETY: the window belongs to this thread.
        unsafe {
            SetWindowPos(
                self.hwnd,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
            );
        }
    }
}

impl Drop for Layer {
    fn drop(&mut self) {
        self.release_bitmap();
        // SAFETY: both handles were created by this layer on this thread.
        unsafe {
            DeleteDC(self.dc);
            DestroyWindow(self.hwnd);
        }
    }
}

/// The Windows backend.
pub struct Active {
    layers: Vec<Layer>,
    /// Invisible window that gives the app a taskbar entry and receives the exit hotkey.
    controller: HWND,
    dpi_awareness: &'static str,
    cursor: (f32, f32),
    fast_timer: bool,
    last_frame: Instant,
}

/// Keeps Windows from slowing this background program down, which shows as a stuttering overlay: no "efficiency
/// mode", no coarse timers, and a slightly raised priority for the thread that draws.
fn keep_smooth() {
    let state = PROCESS_POWER_THROTTLING_STATE {
        Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED
            | PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION,
        StateMask: 0,
    };
    // SAFETY: the pseudo handles are always valid and `state` matches the information class and size.  Older
    // Windows versions refuse the call, which is fine.
    unsafe {
        SetProcessInformation(
            GetCurrentProcess(),
            ProcessPowerThrottling,
            std::ptr::from_ref(&state).cast(),
            std::mem::size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
        );
        SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
    }
}

/// Creates the windows, registers the exit hotkey and makes the process DPI aware.
pub fn create_backend(settings_dir: &Path) -> Result<Active, String> {
    // SAFETY: a documented constant; fails harmlessly when awareness was already set.
    let aware =
        unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) } != 0;
    // SAFETY: a null name returns the handle of this executable.
    let instance = unsafe { GetModuleHandleW(null()) };
    keep_smooth();
    // SAFETY: a resource id of this executable; null (no icon) when the resource is missing.
    let icon = unsafe { LoadIconW(instance, ICON_ID as *const u16) };
    // SAFETY: as above, at the small size the taskbar and Alt+Tab use.
    let small_icon = unsafe {
        LoadImageW(
            instance,
            ICON_ID as *const u16,
            IMAGE_ICON,
            GetSystemMetrics(SM_CXSMICON),
            GetSystemMetrics(SM_CYSMICON),
            LR_SHARED,
        )
    };
    let class = wide("RubberRingOverlay");
    let description = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(window_proc),
        hInstance: instance,
        lpszClassName: class.as_ptr(),
        hIcon: icon,
        hIconSm: small_icon,
        // SAFETY: loading a stock cursor.
        hCursor: unsafe { LoadCursorW(null_mut(), IDC_ARROW) },
        // SAFETY: zero is the documented "none" for every other member.
        ..unsafe { std::mem::zeroed() }
    };
    // SAFETY: `description` and the class name are valid for the call.
    if unsafe { RegisterClassExW(&description) } == 0 {
        return Err(format!(
            "Cannot register the overlay window class: {}",
            std::io::Error::last_os_error()
        ));
    }

    let title = wide("Rubber Ring Follower");
    // SAFETY: as in `Layer::new`.
    let controller = unsafe {
        CreateWindowExW(
            WS_EX_APPWINDOW,
            class.as_ptr(),
            title.as_ptr(),
            WS_POPUP | WS_SYSMENU | WS_MINIMIZEBOX,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            instance,
            null(),
        )
    };
    if controller.is_null() {
        return Err(format!(
            "Cannot create the controller window: {}",
            std::io::Error::last_os_error()
        ));
    }
    // SAFETY: the window was just created by this thread.
    unsafe { ShowWindow(controller, SW_SHOWNOACTIVATE) };

    let layers = LAYERS
        .iter()
        .map(|&id| Layer::new(id, &class, instance))
        .collect::<Result<Vec<_>, _>>()?;

    // SAFETY: registers Ctrl+Alt+F12 for a window of this thread.
    if unsafe {
        RegisterHotKey(
            controller,
            EXIT_HOTKEY_ID,
            MOD_CONTROL | MOD_ALT | MOD_NOREPEAT,
            u32::from(VK_F12),
        )
    } == 0
    {
        config::log_line(
            settings_dir,
            "Ctrl+Alt+F12 is used by another program; close Rubber Ring from the taskbar or the web panel.",
        );
    }

    Ok(Active {
        layers,
        controller,
        dpi_awareness: if aware {
            "per-monitor v2"
        } else {
            "set by the system"
        },
        cursor: (0.0, 0.0),
        fast_timer: false,
        last_frame: Instant::now(),
    })
}

impl Active {
    /// 1 ms timer resolution while something is on screen, the default otherwise (saves power).
    fn set_fast_timer(&mut self, fast: bool) {
        if fast != self.fast_timer {
            // SAFETY: every `timeBeginPeriod(1)` is paired with one `timeEndPeriod(1)`.
            unsafe {
                if fast {
                    timeBeginPeriod(1);
                } else {
                    timeEndPeriod(1);
                }
            }
            self.fast_timer = fast;
        }
    }
}

impl Drop for Active {
    fn drop(&mut self) {
        self.set_fast_timer(false);
        self.layers.clear();
        // SAFETY: the controller and its hotkey belong to this thread.
        unsafe {
            UnregisterHotKey(self.controller, EXIT_HOTKEY_ID);
            DestroyWindow(self.controller);
        }
    }
}

fn metric(index: i32) -> i32 {
    // SAFETY: no preconditions.
    unsafe { GetSystemMetrics(index) }
}

fn held(key: u16) -> bool {
    // SAFETY: no preconditions.
    unsafe { GetAsyncKeyState(i32::from(key)) < 0 }
}

impl Backend for Active {
    fn name(&self) -> &'static str {
        "layered-window"
    }
    fn info(&self) -> String {
        "Per-pixel-alpha layered windows composited by the Windows desktop (GPU).".into()
    }
    fn dpi_awareness(&self) -> String {
        self.dpi_awareness.into()
    }
    fn draws(&self) -> bool {
        true
    }
    fn wants_bgra(&self) -> bool {
        true
    }
    fn owns_cursor(&self) -> bool {
        true
    }
    fn font(&self) -> Option<Vec<u8>> {
        let windows = std::env::var_os("WINDIR")?;
        std::fs::read(Path::new(&windows).join("Fonts").join("consolab.ttf")).ok()
    }
    fn auto_ui_scale(&self) -> (f64, String) {
        // SAFETY: no preconditions.
        let dpi = unsafe { GetDpiForSystem() };
        scale_from_display(dpi, metric(SM_CYSCREEN).max(1) as u32)
    }
    fn screen(&mut self) -> Rect {
        Rect {
            x: metric(SM_XVIRTUALSCREEN),
            y: metric(SM_YVIRTUALSCREEN),
            w: metric(SM_CXVIRTUALSCREEN).max(1) as u32,
            h: metric(SM_CYVIRTUALSCREEN).max(1) as u32,
        }
    }
    fn monitor_count(&self) -> u32 {
        metric(SM_CMONITORS).max(0) as u32
    }
    fn cursor(&mut self, _shared: &Shared) -> (f32, f32) {
        let mut point = POINT { x: 0, y: 0 };
        // SAFETY: `point` is writable.  Failure (locked desktop) keeps the last position.
        if unsafe { GetCursorPos(&mut point) } != 0 {
            self.cursor = (point.x as f32, point.y as f32);
        }
        self.cursor
    }
    fn buttons(&mut self) -> Buttons {
        Buttons {
            left: held(VK_LBUTTON),
            right: held(VK_RBUTTON),
            middle: held(VK_MBUTTON),
        }
    }
    /// One frame per screen refresh.  A timer of its own drifts against the screen, which shows the same frame
    /// twice every so often and skips the next one.
    fn wait_for_frame(&mut self, deadline: Instant) {
        if self.layers.iter().any(|l| l.visible) {
            // A few refreshes at most: a very fast screen needs more than one, and a flush that returns at once
            // (display off) must not turn this into a busy loop.
            for _ in 0..3 {
                // SAFETY: no preconditions; waits for the desktop window manager's next composition.
                if unsafe { DwmFlush() } != 0 {
                    break;
                }
                if self.last_frame.elapsed() >= MIN_FRAME {
                    self.last_frame = Instant::now();
                    return;
                }
            }
        }
        if let Some(wait) = deadline.checked_duration_since(Instant::now()) {
            std::thread::sleep(wait);
        }
        self.last_frame = Instant::now();
    }
    fn present(&mut self, surfaces: &[Surface<'_>]) {
        for layer in &mut self.layers {
            match surfaces.iter().find(|s| s.id == layer.id) {
                Some(surface) => layer.show(surface),
                None => layer.hide(),
            }
        }
        let anything = self.layers.iter().any(|l| l.visible);
        self.set_fast_timer(anything);
    }
    fn keep_on_top(&mut self) {
        // Bottom to top, so that the toast stays above the cursor effects.
        for layer in self.layers.iter().filter(|l| l.visible) {
            layer.raise();
        }
    }
    fn pump(&mut self) -> bool {
        // SAFETY: a zeroed MSG is a valid out-parameter; messages of this thread only.
        unsafe {
            let mut message: MSG = std::mem::zeroed();
            while PeekMessageW(&mut message, null_mut(), 0, 0, PM_REMOVE) != 0 {
                if message.message == WM_QUIT
                    || (message.message == WM_HOTKEY && message.wParam == EXIT_HOTKEY_ID as usize)
                {
                    QUIT.store(true, Ordering::SeqCst);
                    continue;
                }
                TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
        QUIT.load(Ordering::SeqCst)
    }
}

/// Windows can always play sounds.
pub fn sound_available() -> bool {
    true
}

/// Plays a WAV from memory and returns when it has finished.
pub fn play_wav(wav: &[u8]) {
    // SAFETY: with `SND_MEMORY | SND_SYNC` the pointer is read only until the call returns.
    unsafe {
        PlaySoundW(
            wav.as_ptr().cast(),
            null_mut(),
            SND_MEMORY | SND_SYNC | SND_NODEFAULT,
        )
    };
}

/// Local wall-clock time as `HH:MM`.
pub fn local_hhmm() -> String {
    // SAFETY: `GetLocalTime` fills the whole structure.
    let time = unsafe {
        let mut time: SYSTEMTIME = std::mem::zeroed();
        GetLocalTime(&mut time);
        time
    };
    format!("{:02}:{:02}", time.wHour, time.wMinute)
}

/// Shows a fatal start-up error: the release build has no console.
pub fn show_error(title: &str, message: &str) {
    let (title, message) = (wide(title), wide(message));
    // SAFETY: both strings are NUL-terminated and live for the call.
    unsafe {
        MessageBoxW(
            null_mut(),
            message.as_ptr(),
            title.as_ptr(),
            MB_OK | MB_ICONERROR,
        )
    };
}
