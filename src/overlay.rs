use crate::app_dir;
use crate::hotkey;
use crate::log_msg;
use crate::safety::{is_safe_to_listen, Blocklist};
use crate::set_breadcrumb;
use crate::voice::VoiceCmd;
use std::ffi::c_void;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Mutex, OnceLock};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontW, CreatePen, CreateRoundRectRgn, CreateSolidBrush, DeleteObject,
    DrawTextW, EndPaint, FillRect, InvalidateRect, LineTo, MoveToEx, RoundRect, SelectObject,
    SetBkMode, SetTextColor, SetWindowRgn, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH,
    DT_LEFT, DT_SINGLELINE, DT_VCENTER, FF_SWISS, OUT_DEFAULT_PRECIS, PAINTSTRUCT, PS_SOLID,
    TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{
    ShellExecuteW, Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE,
    NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DispatchMessageW,
    GetCursorPos, GetMessageW, KillTimer, LoadCursorW, LoadIconW, PostMessageW, PostQuitMessage,
    RegisterClassExW, SetForegroundWindow, SetLayeredWindowAttributes, SetTimer, ShowWindow,
    SystemParametersInfoW, TrackPopupMenu, TranslateMessage, CS_HREDRAW, CS_VREDRAW, IDC_ARROW,
    IDI_APPLICATION, LWA_ALPHA, MA_NOACTIVATE, MF_GRAYED, MF_SEPARATOR, MF_STRING, MSG,
    SPI_GETWORKAREA, SW_HIDE, SW_SHOWNOACTIVATE, SW_SHOWNORMAL,
    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_RIGHTBUTTON, WM_APP,
    WM_COMMAND, WM_DESTROY, WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_PAINT, WM_RBUTTONUP, WM_TIMER,
    WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_POPUP,
};

pub const WM_APP_CTRL_DOWN: u32 = WM_APP + 1;
pub const WM_APP_CTRL_UP: u32 = WM_APP + 2;
pub const WM_APP_CTRL_CANCEL: u32 = WM_APP + 3;
const WM_APP_UPDATE_PILL: u32 = WM_APP + 4;
const WM_APP_TRAY: u32 = WM_APP + 10;

const TRAY_ICON_ID: u32 = 1;
const IDM_EXIT: usize = 1001;
const IDM_OPEN_LOG: usize = 1002;

const TIMER_THRESHOLD: usize = 1;
const TIMER_AUTO_HIDE: usize = 2;
const PILL_WIDTH: i32 = 280;
const PILL_HEIGHT: i32 = 44;

#[derive(Clone, Copy, PartialEq)]
pub enum PillKind {
    Hidden,
    Listening,
    Hearing,
    Success,
    Warning,
    Blocked,
}

struct PillState {
    kind: PillKind,
    text: String,
    auto_hide_ms: u32,
}

static OVERLAY_HWND: AtomicIsize = AtomicIsize::new(0);
static BLOCKLIST: OnceLock<Blocklist> = OnceLock::new();
static VOICE_TX: OnceLock<Sender<VoiceCmd>> = OnceLock::new();
static HOLD_THRESHOLD_MS: OnceLock<u32> = OnceLock::new();
static PILL_STATE: OnceLock<Mutex<PillState>> = OnceLock::new();

fn pill_state() -> &'static Mutex<PillState> {
    PILL_STATE.get_or_init(|| {
        Mutex::new(PillState {
            kind: PillKind::Hidden,
            text: String::new(),
            auto_hide_ms: 0,
        })
    })
}

pub fn set_pill_status(kind: PillKind, text: &str, auto_hide_ms: u32) {
    if let Ok(mut st) = pill_state().lock() {
        st.kind = kind;
        st.text = text.to_string();
        st.auto_hide_ms = auto_hide_ms;
    }
    let raw = OVERLAY_HWND.load(Ordering::SeqCst);
    if raw != 0 {
        unsafe {
            let _ = PostMessageW(HWND(raw as *mut _), WM_APP_UPDATE_PILL, WPARAM(0), LPARAM(0));
        }
    }
}

pub fn create_overlay(
    blocklist: Blocklist,
    voice_tx: Sender<VoiceCmd>,
    hold_threshold_ms: u32,
) -> windows::core::Result<HWND> {
    let _ = BLOCKLIST.set(blocklist);
    let _ = VOICE_TX.set(voice_tx);
    let _ = HOLD_THRESHOLD_MS.set(hold_threshold_ms.max(100));

    unsafe {
        let hmodule = GetModuleHandleW(None)?;
        let hinstance = HINSTANCE::from(hmodule);
        let class_name = w!("VoiceControlMicPill");

        let app_icon = LoadIconW(hinstance, PCWSTR(1 as *const u16))
            .or_else(|_| LoadIconW(None, IDI_APPLICATION))?;

        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wnd_proc),
            hInstance: hinstance,
            hIcon: app_icon,
            hIconSm: app_icon,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            lpszClassName: class_name,
            ..Default::default()
        };
        RegisterClassExW(&wc);

        let (x, y) = calc_bottom_center_pos();
        let ex_style = WS_EX_TOPMOST
            | WS_EX_LAYERED
            | WS_EX_TRANSPARENT
            | WS_EX_NOACTIVATE
            | WS_EX_TOOLWINDOW;

        let hwnd = CreateWindowExW(
            ex_style,
            class_name,
            w!("VoiceControlOverlay"),
            WS_POPUP,
            x,
            y,
            PILL_WIDTH,
            PILL_HEIGHT,
            None,
            None,
            hinstance,
            None,
        )?;

        OVERLAY_HWND.store(hwnd.0 as isize, Ordering::SeqCst);

        let rgn = CreateRoundRectRgn(0, 0, PILL_WIDTH + 1, PILL_HEIGHT + 1, PILL_HEIGHT, PILL_HEIGHT);
        SetWindowRgn(hwnd, rgn, true);
        SetLayeredWindowAttributes(hwnd, COLORREF(0), 236, LWA_ALPHA)?;

        add_tray_icon(hwnd, app_icon);

        Ok(hwnd)
    }
}

unsafe fn add_tray_icon(hwnd: HWND, hicon: windows::Win32::UI::WindowsAndMessaging::HICON) {
    let mut nid = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: TRAY_ICON_ID,
        uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
        uCallbackMessage: WM_APP_TRAY,
        hIcon: hicon,
        ..Default::default()
    };

    let tip = "Voice Control (Hold Ctrl to speak)";
    for (i, ch) in tip.encode_utf16().take(nid.szTip.len() - 1).enumerate() {
        nid.szTip[i] = ch;
    }

    let _ = Shell_NotifyIconW(NIM_ADD, &nid);
}

pub fn remove_tray_icon(hwnd: HWND) {
    unsafe {
        let nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: TRAY_ICON_ID,
            ..Default::default()
        };
        let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
    }
}

unsafe fn show_tray_menu(hwnd: HWND) {
    set_breadcrumb(30, 0);
    if let Ok(menu) = CreatePopupMenu() {
        let _ = AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, w!("Voice Control - Running"));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(menu, MF_STRING, IDM_OPEN_LOG, w!("Open Log"));
        let _ = AppendMenuW(menu, MF_STRING, IDM_EXIT, w!("Exit"));

        let mut pt = POINT::default();
        if GetCursorPos(&mut pt).is_ok() {
            let _ = SetForegroundWindow(hwnd);
            let _ = TrackPopupMenu(
                menu,
                TPM_BOTTOMALIGN | TPM_LEFTALIGN | TPM_RIGHTBUTTON,
                pt.x,
                pt.y,
                0,
                hwnd,
                None,
            );
        }
        let _ = DestroyMenu(menu);
    }
    set_breadcrumb(31, 0);
}

pub fn run_message_loop() {
    unsafe {
        let mut msg = MSG::default();
        loop {
            set_breadcrumb(1, 0);
            let ret = GetMessageW(&mut msg, None, 0, 0).0;
            if ret <= 0 {
                break;
            }
            set_breadcrumb(2, msg.message);
            let _ = TranslateMessage(&msg);
            set_breadcrumb(3, msg.message);
            DispatchMessageW(&msg);
        }
    }
}

unsafe fn calc_bottom_center_pos() -> (i32, i32) {
    let mut work_area = RECT::default();
    let _ = SystemParametersInfoW(
        SPI_GETWORKAREA,
        0,
        Some(&mut work_area as *mut _ as *mut c_void),
        SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
    );
    let screen_w = work_area.right - work_area.left;
    let x = work_area.left + (screen_w - PILL_WIDTH) / 2;
    let y = work_area.bottom - PILL_HEIGHT - 18;
    (x, y)
}

unsafe fn apply_pill_state(hwnd: HWND) {
    set_breadcrumb(40, 0);
    let (kind, auto_hide) = if let Ok(st) = pill_state().lock() {
        (st.kind, st.auto_hide_ms)
    } else {
        (PillKind::Hidden, 0)
    };

    let _ = KillTimer(hwnd, TIMER_AUTO_HIDE);

    if kind == PillKind::Hidden {
        let _ = ShowWindow(hwnd, SW_HIDE);
        return;
    }

    let _ = InvalidateRect(hwnd, None, true);
    let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);

    if auto_hide > 0 {
        SetTimer(hwnd, TIMER_AUTO_HIDE, auto_hide, None);
    }
    set_breadcrumb(41, 0);
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    set_breadcrumb(20, msg);
    match msg {
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),

        WM_APP_TRAY => {
            let event = lparam.0 as u32;
            if event == WM_RBUTTONUP || event == WM_LBUTTONUP {
                show_tray_menu(hwnd);
            }
            LRESULT(0)
        }

        WM_COMMAND => {
            match wparam.0 & 0xFFFF {
                IDM_OPEN_LOG => {
                    let log_path = app_dir().join("voice_control.log");
                    let wide: Vec<u16> = log_path
                        .to_string_lossy()
                        .encode_utf16()
                        .chain(std::iter::once(0))
                        .collect();
                    ShellExecuteW(
                        None,
                        w!("open"),
                        PCWSTR(wide.as_ptr()),
                        PCWSTR::null(),
                        PCWSTR::null(),
                        SW_SHOWNORMAL,
                    );
                }
                IDM_EXIT => {
                    remove_tray_icon(hwnd);
                    PostQuitMessage(0);
                }
                _ => {}
            }
            LRESULT(0)
        }

        WM_APP_UPDATE_PILL => {
            apply_pill_state(hwnd);
            LRESULT(0)
        }

        WM_APP_CTRL_DOWN => {
            let _ = KillTimer(hwnd, TIMER_AUTO_HIDE);
            let ms = *HOLD_THRESHOLD_MS.get().unwrap_or(&300);
            SetTimer(hwnd, TIMER_THRESHOLD, ms, None);
            LRESULT(0)
        }

        WM_APP_CTRL_CANCEL => {
            let _ = KillTimer(hwnd, TIMER_THRESHOLD);
            let was_active = pill_state()
                .lock()
                .map(|st| matches!(st.kind, PillKind::Listening | PillKind::Hearing))
                .unwrap_or(false);
            if was_active {
                if let Ok(mut st) = pill_state().lock() {
                    st.kind = PillKind::Hidden;
                    st.auto_hide_ms = 0;
                }
                let _ = ShowWindow(hwnd, SW_HIDE);
                if let Some(tx) = VOICE_TX.get() {
                    let _ = tx.send(VoiceCmd::Cancel);
                }
            }
            LRESULT(0)
        }

        WM_APP_CTRL_UP => {
            let _ = KillTimer(hwnd, TIMER_THRESHOLD);
            let was_active = pill_state()
                .lock()
                .map(|st| matches!(st.kind, PillKind::Listening | PillKind::Hearing))
                .unwrap_or(false);
            if was_active {
                if let Some(tx) = VOICE_TX.get() {
                    let _ = tx.send(VoiceCmd::Stop);
                }
            }
            LRESULT(0)
        }

        WM_TIMER => {
            if wparam.0 == TIMER_THRESHOLD {
                let _ = KillTimer(hwnd, TIMER_THRESHOLD);
                if hotkey::is_ctrl_held_cleanly() {
                    log_msg("Ctrl threshold reached -> checking safety...");
                    let bl = BLOCKLIST.get().expect("blocklist initialized");
                    match is_safe_to_listen(bl) {
                        Ok(()) => {
                            log_msg("Safety OK -> showing pill.");
                            if let Ok(mut st) = pill_state().lock() {
                                st.kind = PillKind::Listening;
                                st.text = "Listening...".into();
                                st.auto_hide_ms = 0;
                            }
                            apply_pill_state(hwnd);
                            if let Some(tx) = VOICE_TX.get() {
                                let _ = tx.send(VoiceCmd::Start);
                            }
                        }
                        Err(reason) => {
                            log_msg(&reason);
                            if let Ok(mut st) = pill_state().lock() {
                                st.kind = PillKind::Blocked;
                                st.text = "Blocked (protected)".into();
                                st.auto_hide_ms = 650;
                            }
                            apply_pill_state(hwnd);
                        }
                    }
                }
            } else if wparam.0 == TIMER_AUTO_HIDE {
                let _ = KillTimer(hwnd, TIMER_AUTO_HIDE);
                if let Ok(mut st) = pill_state().lock() {
                    st.kind = PillKind::Hidden;
                    st.auto_hide_ms = 0;
                }
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
            LRESULT(0)
        }

        WM_PAINT => {
            set_breadcrumb(50, msg);
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);

            let bg_brush = CreateSolidBrush(COLORREF(0x001E1918));
            let rect = RECT {
                left: 0,
                top: 0,
                right: PILL_WIDTH,
                bottom: PILL_HEIGHT,
            };
            FillRect(hdc, &rect, bg_brush);
            let _ = DeleteObject(bg_brush);

            let (kind, label) = if let Ok(st) = pill_state().lock() {
                (st.kind, st.text.clone())
            } else {
                (PillKind::Listening, "Listening...".into())
            };

            let accent = match kind {
                PillKind::Listening => COLORREF(0x00F8BD38),
                PillKind::Hearing => COLORREF(0x0081B910),
                PillKind::Success => COLORREF(0x005EC522),
                PillKind::Warning => COLORREF(0x000B9EF5),
                PillKind::Blocked => COLORREF(0x004444EF),
                PillKind::Hidden => COLORREF(0x00F8BD38),
            };

            let mic_brush = CreateSolidBrush(accent);
            let mic_pen = CreatePen(PS_SOLID, 2, accent);
            let old_brush = SelectObject(hdc, mic_brush);
            let old_pen = SelectObject(hdc, mic_pen);

            let _ = RoundRect(hdc, 22, 11, 32, 26, 8, 8);
            let _ = MoveToEx(hdc, 27, 26, None);
            let _ = LineTo(hdc, 27, 33);
            let _ = MoveToEx(hdc, 21, 33, None);
            let _ = LineTo(hdc, 33, 33);

            SelectObject(hdc, old_brush);
            SelectObject(hdc, old_pen);
            let _ = DeleteObject(mic_brush);
            let _ = DeleteObject(mic_pen);

            let font = CreateFontW(
                17,
                0,
                0,
                0,
                600,
                0,
                0,
                0,
                DEFAULT_CHARSET.0 as u32,
                OUT_DEFAULT_PRECIS.0 as u32,
                CLIP_DEFAULT_PRECIS.0 as u32,
                5,
                (DEFAULT_PITCH.0 | FF_SWISS.0) as u32,
                w!("Segoe UI"),
            );
            let old_font = SelectObject(hdc, font);
            SetBkMode(hdc, TRANSPARENT);
            SetTextColor(hdc, COLORREF(0x00F5F5F5));

            let mut text_rect = RECT {
                left: 44,
                top: 0,
                right: PILL_WIDTH - 14,
                bottom: PILL_HEIGHT,
            };
            let display: String = label.chars().take(28).collect();
            let mut wide: Vec<u16> = display.encode_utf16().collect();
            if !wide.is_empty() {
                DrawTextW(
                    hdc,
                    &mut wide,
                    &mut text_rect,
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE,
                );
            }

            SelectObject(hdc, old_font);
            let _ = DeleteObject(font);
            let _ = EndPaint(hwnd, &ps);
            set_breadcrumb(51, msg);
            LRESULT(0)
        }

        WM_DESTROY => {
            remove_tray_icon(hwnd);
            LRESULT(0)
        }
        _ => {
            set_breadcrumb(21, msg);
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
    }
}
