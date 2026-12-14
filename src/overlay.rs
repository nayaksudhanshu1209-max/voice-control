use crate::hotkey;
use crate::log_msg;
use crate::safety::{is_safe_to_listen, Blocklist};
use std::ffi::c_void;
use std::sync::OnceLock;
use windows::core::w;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontW, CreatePen, CreateRoundRectRgn, CreateSolidBrush, DeleteObject,
    DrawTextW, EndPaint, FillRect, InvalidateRect, LineTo, MoveToEx, RoundRect, SelectObject,
    SetBkMode, SetTextColor, SetWindowRgn, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH,
    DT_LEFT, DT_SINGLELINE, DT_VCENTER, FF_SWISS, OUT_DEFAULT_PRECIS, PAINTSTRUCT, PS_SOLID,
    TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, KillTimer, LoadCursorW,
    RegisterClassExW, SetLayeredWindowAttributes, SetTimer, ShowWindow, SystemParametersInfoW,
    TranslateMessage, CS_HREDRAW, CS_VREDRAW, IDC_ARROW, LWA_ALPHA, MA_NOACTIVATE, MSG,
    SPI_GETWORKAREA, SW_HIDE, SW_SHOWNOACTIVATE, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, WM_APP,
    WM_DESTROY, WM_MOUSEACTIVATE, WM_PAINT, WM_TIMER, WNDCLASSEXW, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

pub const WM_APP_CTRL_DOWN: u32 = WM_APP + 1;
pub const WM_APP_CTRL_UP: u32 = WM_APP + 2;
pub const WM_APP_CTRL_CANCEL: u32 = WM_APP + 3;

const TIMER_THRESHOLD: usize = 1;
const TIMER_HIDE_BLOCKED: usize = 2;
const HOLD_THRESHOLD_MS: u32 = 300;
const PILL_WIDTH: i32 = 160;
const PILL_HEIGHT: i32 = 44;

static BLOCKLIST: OnceLock<Blocklist> = OnceLock::new();
static mut OVERLAY_STATE: OverlayState = OverlayState::Hidden;

#[derive(Clone, Copy, PartialEq)]
enum OverlayState {
    Hidden,
    Listening,
    Blocked,
}

pub fn create_overlay(blocklist: Blocklist) -> windows::core::Result<HWND> {
    let _ = BLOCKLIST.set(blocklist);

    unsafe {
        let hinstance = GetModuleHandleW(None)?;
        let class_name = w!("VoiceControlMicPill");

        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wnd_proc),
            hInstance: hinstance.into(),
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

        // Rounded pill shape + translucent alpha (works identically on Win 10 & 11)
        let rgn = CreateRoundRectRgn(0, 0, PILL_WIDTH + 1, PILL_HEIGHT + 1, PILL_HEIGHT, PILL_HEIGHT);
        SetWindowRgn(hwnd, rgn, true);
        SetLayeredWindowAttributes(hwnd, COLORREF(0), 232, LWA_ALPHA)?;

        Ok(hwnd)
    }
}

pub fn run_message_loop() {
    unsafe {
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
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

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),

        WM_APP_CTRL_DOWN => {
            let _ = KillTimer(hwnd, TIMER_HIDE_BLOCKED);
            SetTimer(hwnd, TIMER_THRESHOLD, HOLD_THRESHOLD_MS, None);
            LRESULT(0)
        }

        WM_APP_CTRL_CANCEL => {
            let _ = KillTimer(hwnd, TIMER_THRESHOLD);
            if OVERLAY_STATE == OverlayState::Listening {
                OVERLAY_STATE = OverlayState::Hidden;
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
            LRESULT(0)
        }

        WM_APP_CTRL_UP => {
            let _ = KillTimer(hwnd, TIMER_THRESHOLD);
            if OVERLAY_STATE == OverlayState::Listening {
                OVERLAY_STATE = OverlayState::Hidden;
                let _ = ShowWindow(hwnd, SW_HIDE);
                // Phase 2 hook: stop listening & process speech here
            }
            LRESULT(0)
        }

        WM_TIMER => {
            if wparam.0 == TIMER_THRESHOLD {
                let _ = KillTimer(hwnd, TIMER_THRESHOLD);
                if hotkey::is_ctrl_held_cleanly() {
                    let bl = BLOCKLIST.get().expect("blocklist initialized");
                    match is_safe_to_listen(bl) {
                        Ok(()) => {
                            OVERLAY_STATE = OverlayState::Listening;
                            let _ = InvalidateRect(hwnd, None, true);
                            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                            // Phase 2 hook: start Microsoft Hybrid speech here
                        }
                        Err(reason) => {
                            log_msg(&reason);
                            OVERLAY_STATE = OverlayState::Blocked;
                            let _ = InvalidateRect(hwnd, None, true);
                            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                            SetTimer(hwnd, TIMER_HIDE_BLOCKED, 550, None);
                        }
                    }
                }
            } else if wparam.0 == TIMER_HIDE_BLOCKED {
                let _ = KillTimer(hwnd, TIMER_HIDE_BLOCKED);
                if OVERLAY_STATE == OverlayState::Blocked {
                    OVERLAY_STATE = OverlayState::Hidden;
                    let _ = ShowWindow(hwnd, SW_HIDE);
                }
            }
            LRESULT(0)
        }

        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);

            // Dark pill background
            let bg_brush = CreateSolidBrush(COLORREF(0x001E1918));
            let rect = RECT {
                left: 0,
                top: 0,
                right: PILL_WIDTH,
                bottom: PILL_HEIGHT,
            };
            FillRect(hdc, &rect, bg_brush);
            let _ = DeleteObject(bg_brush);

            // Accent color: Cyan for Listening, Red for Blocked
            let (accent, label) = match OVERLAY_STATE {
                OverlayState::Blocked => (COLORREF(0x004444EF), "Blocked"),
                _ => (COLORREF(0x00F8BD38), "Listening..."),
            };

            // Draw minimalist vector microphone icon on the left
            let mic_brush = CreateSolidBrush(accent);
            let mic_pen = CreatePen(PS_SOLID, 2, accent);
            let old_brush = SelectObject(hdc, mic_brush);
            let old_pen = SelectObject(hdc, mic_pen);

            // Mic capsule
            let _ = RoundRect(hdc, 22, 11, 32, 26, 8, 8);
            // Mic stem & base
            let _ = MoveToEx(hdc, 27, 26, None);
            let _ = LineTo(hdc, 27, 33);
            let _ = MoveToEx(hdc, 21, 33, None);
            let _ = LineTo(hdc, 33, 33);

            SelectObject(hdc, old_brush);
            SelectObject(hdc, old_pen);
            let _ = DeleteObject(mic_brush);
            let _ = DeleteObject(mic_pen);

            // Draw label text
            let font = CreateFontW(
                18,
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
                5, // CLEARTYPE_QUALITY
                (DEFAULT_PITCH.0 | FF_SWISS.0) as u32,
                w!("Segoe UI"),
            );
            let old_font = SelectObject(hdc, font);
            SetBkMode(hdc, TRANSPARENT);
            SetTextColor(hdc, COLORREF(0x00F5F5F5));

            let mut text_rect = RECT {
                left: 44,
                top: 0,
                right: PILL_WIDTH - 12,
                bottom: PILL_HEIGHT,
            };
            let mut wide: Vec<u16> = label.encode_utf16().collect();
            DrawTextW(
                hdc,
                &mut wide,
                &mut text_rect,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE,
            );

            SelectObject(hdc, old_font);
            let _ = DeleteObject(font);
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }

        WM_DESTROY => LRESULT(0),
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}