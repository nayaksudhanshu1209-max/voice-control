#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod actions;
mod hotkey;
mod overlay;
mod safety;
mod voice;

use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HMODULE};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows::Win32::System::Diagnostics::Debug::{
    SetUnhandledExceptionFilter, EXCEPTION_POINTERS,
};
use windows::Win32::System::LibraryLoader::{
    GetModuleFileNameW, GetModuleHandleExW, GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS,
    GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
};
use windows::Win32::System::Threading::{CreateMutexW, GetCurrentThreadId};
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};

pub static LAST_STEP: AtomicU32 = AtomicU32::new(0);
pub static LAST_MSG: AtomicU32 = AtomicU32::new(0);

pub fn set_breadcrumb(step: u32, msg: u32) {
    LAST_STEP.store(step, Ordering::SeqCst);
    LAST_MSG.store(msg, Ordering::SeqCst);
}

pub fn app_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."))
}

pub fn log_msg(msg: &str) {
    let path = app_dir().join("voice_control.log");
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(file, "{msg}");
    }
}

unsafe extern "system" fn crash_handler(info: *const EXCEPTION_POINTERS) -> i32 {
    let tid = GetCurrentThreadId();
    let step = LAST_STEP.load(Ordering::SeqCst);
    let msg = LAST_MSG.load(Ordering::SeqCst);

    if !info.is_null() && !(*info).ExceptionRecord.is_null() {
        let rec = &*(*info).ExceptionRecord;
        let code = rec.ExceptionCode.0 as u32;
        let addr = rec.ExceptionAddress as usize;
        let rw = rec.ExceptionInformation[0];
        let fault_addr = rec.ExceptionInformation[1];

        let mut mod_name = String::from("unknown");
        let mut offset = 0usize;
        let mut hmod = HMODULE::default();
        if GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            PCWSTR(addr as *const u16),
            &mut hmod,
        )
        .is_ok()
        {
            let mut buf = [0u16; 260];
            let len = GetModuleFileNameW(hmod, &mut buf) as usize;
            if len > 0 {
                let full = String::from_utf16_lossy(&buf[..len]);
                mod_name = full.rsplit('\\').next().unwrap_or(&full).to_string();
                offset = addr.saturating_sub(hmod.0 as usize);
            }
        }

        log_msg(&format!(
            "CRASH [tid={tid} step={step} msg=0x{msg:04X}]: 0x{code:08X} at {mod_name}+0x{offset:X} (rw={rw} fault=0x{fault_addr:X})"
        ));
    } else {
        log_msg(&format!(
            "CRASH [tid={tid} step={step} msg=0x{msg:04X}]: Unhandled Windows exception"
        ));
    }
    0
}

fn main() {
    std::panic::set_hook(Box::new(|info| {
        log_msg(&format!("PANIC: {info}"));
    }));

    unsafe {
        SetUnhandledExceptionFilter(Some(crash_handler));

        let mutex = CreateMutexW(None, false, w!("Local\\VoiceControlSingleInstanceMutex"));
        if GetLastError() == ERROR_ALREADY_EXISTS {
            if let Ok(h) = mutex {
                let _ = CloseHandle(h);
            }
            return;
        }

        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);

        let main_tid = GetCurrentThreadId();
        log_msg(&format!("=== Voice Control started [main_tid={main_tid}] ==="));

        let blocklist = safety::load_blocklist(&app_dir().join("blocklist.json"));
        let config = actions::load_config(&app_dir().join("commands.json"));
        let hold_ms = config.hold_threshold_ms;

        let voice_tx = voice::spawn_voice_worker(config);

        let overlay_hwnd = match overlay::create_overlay(blocklist, voice_tx.clone(), hold_ms) {
            Ok(hwnd) => hwnd,
            Err(e) => {
                log_msg(&format!("Fatal overlay error: {e}"));
                let _ = voice_tx.send(voice::VoiceCmd::Shutdown);
                if let Ok(h) = mutex {
                    let _ = CloseHandle(h);
                }
                return;
            }
        };
        log_msg("Overlay and tray icon ready.");

        let hook = match hotkey::install_hook(overlay_hwnd) {
            Ok(h) => h,
            Err(e) => {
                log_msg(&format!("Fatal keyboard hook error: {e}"));
                overlay::remove_tray_icon(overlay_hwnd);
                let _ = voice_tx.send(voice::VoiceCmd::Shutdown);
                if let Ok(h) = mutex {
                    let _ = CloseHandle(h);
                }
                return;
            }
        };
        log_msg("Keyboard hook active. Hold Ctrl to speak.");

        overlay::run_message_loop();

        let _ = voice_tx.send(voice::VoiceCmd::Shutdown);
        overlay::remove_tray_icon(overlay_hwnd);
        hotkey::remove_hook(hook);

        if let Ok(h) = mutex {
            let _ = CloseHandle(h);
        }
        log_msg("=== Voice Control exited cleanly ===");
    }
}