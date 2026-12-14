#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod actions;
mod hotkey;
mod overlay;
mod safety;
mod voice;

use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;
use windows::core::w;
use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows::Win32::System::Diagnostics::Debug::{
    SetUnhandledExceptionFilter, EXCEPTION_POINTERS,
};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};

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
    if !info.is_null() && !(*info).ExceptionRecord.is_null() {
        let code = (*(*info).ExceptionRecord).ExceptionCode.0 as u32;
        let addr = (*(*info).ExceptionRecord).ExceptionAddress as usize;
        log_msg(&format!(
            "CRASH: Unhandled Windows exception 0x{code:08X} at 0x{addr:X}"
        ));
    } else {
        log_msg("CRASH: Unhandled Windows exception");
    }
    0 // EXCEPTION_CONTINUE_SEARCH
}

fn main() {
    std::panic::set_hook(Box::new(|info| {
        log_msg(&format!("PANIC: {info}"));
    }));

    unsafe {
        SetUnhandledExceptionFilter(Some(crash_handler));

        // Single-instance guard: exit immediately if already running
        let mutex = CreateMutexW(None, false, w!("Local\\VoiceControlSingleInstanceMutex"));
        if GetLastError() == ERROR_ALREADY_EXISTS {
            if let Ok(h) = mutex {
                let _ = CloseHandle(h);
            }
            return;
        }

        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);

        log_msg("=== Voice Control started ===");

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