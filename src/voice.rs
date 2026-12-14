use crate::actions::{self, AppConfig};
use crate::log_msg;
use crate::overlay::{set_pill_status, PillKind};
use std::ffi::c_void;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::thread;
use std::time::{Duration, Instant};
use windows::core::{IUnknown, Interface, PCWSTR, PWSTR};
use windows::Win32::Media::Speech::{
    ISpEventSource, ISpPhrase, ISpRecoContext, ISpRecoGrammar, ISpRecoResult, ISpRecognizer,
    SpInprocRecognizer, SpMMAudioIn, SPEVENT, SPLO_STATIC, SPRST_ACTIVE, SPRST_INACTIVE,
    SPRS_ACTIVE, SPRS_INACTIVE,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
};

pub enum VoiceCmd {
    Start,
    Stop,
    Cancel,
    Shutdown,
}

// SAPI 5 Speech Recognition event IDs (sapi.h SPEVENTENUM)
const SPEI_SOUND_START: u16 = 35;
const SPEI_RECOGNITION: u16 = 38;
const SPEI_HYPOTHESIS: u16 = 39;
const SPFEI_FLAGCHECK: u64 = (1u64 << 30) | (1u64 << 33);

// SAPI 5 lParam type (sapi.h SPEVENTLPARAMTYPE)
const SPET_LPARAM_IS_TOKEN: u16 = 1;
const SPET_LPARAM_IS_OBJECT: u16 = 2;

#[repr(C)]
#[derive(Default)]
struct RawSpEvent {
    event_id: u16,
    param_type: u16,
    stream_num: u32,
    audio_offset: u64,
    wparam: usize,
    lparam: isize,
}

struct SapiEngine {
    recognizer: ISpRecognizer,
    event_source: ISpEventSource,
    grammar: ISpRecoGrammar,
}

pub fn spawn_voice_worker(config: AppConfig) -> Sender<VoiceCmd> {
    let (tx, rx) = mpsc::channel::<VoiceCmd>();

    thread::spawn(move || {
        let _ = catch_unwind(AssertUnwindSafe(move || {
            unsafe {
                let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            }

            let app_index = actions::build_app_index();
            log_msg(&format!("Indexed {} Start Menu apps.", app_index.len()));

            let mut engine: Option<SapiEngine> = None;
            let mut listening = false;
            let mut finalized_chunks: Vec<String> = Vec::new();
            let mut last_hypothesis = String::new();

            loop {
                let next_cmd = if listening {
                    match rx.recv_timeout(Duration::from_millis(20)) {
                        Ok(cmd) => Some(cmd),
                        Err(RecvTimeoutError::Timeout) => None,
                        Err(RecvTimeoutError::Disconnected) => break,
                    }
                } else {
                    match rx.recv() {
                        Ok(cmd) => Some(cmd),
                        Err(_) => break,
                    }
                };

                if listening {
                    if let Some(ref eng) = engine {
                        drain_sapi_events(
                            &eng.event_source,
                            &mut finalized_chunks,
                            &mut last_hypothesis,
                            true,
                        );
                    }
                }

                let Some(cmd) = next_cmd else {
                    continue;
                };

                match cmd {
                    VoiceCmd::Start => {
                        if listening {
                            continue;
                        }
                        if engine.is_none() {
                            set_pill_status(PillKind::Listening, "Starting mic...", 0);
                            engine = init_sapi_engine();
                        }
                        let Some(ref eng) = engine else {
                            set_pill_status(
                                PillKind::Blocked,
                                "SAPI init failed (Open Log)",
                                1800,
                            );
                            continue;
                        };

                        finalized_chunks.clear();
                        last_hypothesis.clear();
                        drain_sapi_events(
                            &eng.event_source,
                            &mut finalized_chunks,
                            &mut last_hypothesis,
                            false,
                        );
                        finalized_chunks.clear();
                        last_hypothesis.clear();

                        unsafe {
                            let res = eng
                                .recognizer
                                .SetRecoState(SPRST_ACTIVE)
                                .and_then(|_| eng.grammar.SetDictationState(SPRS_ACTIVE));
                            match res {
                                Ok(()) => {
                                    listening = true;
                                    set_pill_status(PillKind::Listening, "Listening...", 0);
                                    log_msg("SAPI 5 offline mic active.");
                                }
                                Err(e) => {
                                    log_msg(&format!(
                                        "SAPI Start failed (0x{:08X}): {e}",
                                        e.code().0 as u32
                                    ));
                                    set_pill_status(
                                        PillKind::Blocked,
                                        "Mic start failed (Open Log)",
                                        1800,
                                    );
                                    engine = None;
                                }
                            }
                        }
                    }

                    VoiceCmd::Stop => {
                        if !listening {
                            continue;
                        }
                        listening = false;
                        set_pill_status(PillKind::Hearing, "Processing...", 0);

                        if let Some(ref eng) = engine {
                            // Stop dictation first so SAPI flushes the final word before closing mic
                            unsafe {
                                let _ = eng.grammar.SetDictationState(SPRS_INACTIVE);
                            }

                            let deadline = Instant::now() + Duration::from_millis(350);
                            while finalized_chunks.is_empty() && Instant::now() < deadline {
                                drain_sapi_events(
                                    &eng.event_source,
                                    &mut finalized_chunks,
                                    &mut last_hypothesis,
                                    false,
                                );
                                if !finalized_chunks.is_empty() {
                                    break;
                                }
                                thread::sleep(Duration::from_millis(20));
                            }

                            unsafe {
                                let _ = eng.recognizer.SetRecoState(SPRST_INACTIVE);
                            }
                        }

                        let spoken = if !finalized_chunks.is_empty() {
                            finalized_chunks.join(" ").trim().to_string()
                        } else {
                            last_hypothesis.trim().to_string()
                        };
                        finalized_chunks.clear();
                        last_hypothesis.clear();

                        if spoken.is_empty() {
                            log_msg("Nothing recognized.");
                            set_pill_status(PillKind::Warning, "No voice heard", 1000);
                        } else {
                            log_msg(&format!("Heard: \"{spoken}\""));
                            let matched = actions::execute_command(&spoken, &config, &app_index);
                            if matched {
                                set_pill_status(PillKind::Success, &format!("✓ {spoken}"), 1100);
                            } else {
                                set_pill_status(PillKind::Warning, &format!("? {spoken}"), 1400);
                            }
                        }
                    }

                    VoiceCmd::Cancel => {
                        if listening {
                            listening = false;
                            if let Some(ref eng) = engine {
                                unsafe {
                                    let _ = eng.grammar.SetDictationState(SPRS_INACTIVE);
                                    let _ = eng.recognizer.SetRecoState(SPRST_INACTIVE);
                                }
                            }
                        }
                        finalized_chunks.clear();
                        last_hypothesis.clear();
                    }

                    VoiceCmd::Shutdown => {
                        if let Some(ref eng) = engine {
                            unsafe {
                                let _ = eng.grammar.SetDictationState(SPRS_INACTIVE);
                                let _ = eng.recognizer.SetRecoState(SPRST_INACTIVE);
                            }
                        }
                        break;
                    }
                }
            }
        }));
    });

    tx
}

fn init_sapi_engine() -> Option<SapiEngine> {
    unsafe {
        let recognizer: ISpRecognizer =
            match CoCreateInstance(&SpInprocRecognizer, None, CLSCTX_INPROC_SERVER) {
                Ok(r) => r,
                Err(e) => {
                    log_msg(&format!("SpInprocRecognizer failed: {e}"));
                    return None;
                }
            };

        let audio: IUnknown = match CoCreateInstance(&SpMMAudioIn, None, CLSCTX_INPROC_SERVER) {
            Ok(a) => a,
            Err(e) => {
                log_msg(&format!("SpMMAudioIn (default mic) failed: {e}"));
                return None;
            }
        };

        if let Err(e) = recognizer.SetInput(&audio, true) {
            log_msg(&format!("SetInput(default mic) failed: {e}"));
            return None;
        }

        let context: ISpRecoContext = match recognizer.CreateRecoContext() {
            Ok(c) => c,
            Err(e) => {
                log_msg(&format!("CreateRecoContext failed: {e}"));
                return None;
            }
        };

        let event_source: ISpEventSource = match context.cast() {
            Ok(es) => es,
            Err(e) => {
                log_msg(&format!("ISpEventSource cast failed: {e}"));
                return None;
            }
        };

        let interest = (1u64 << SPEI_SOUND_START)
            | (1u64 << SPEI_RECOGNITION)
            | (1u64 << SPEI_HYPOTHESIS)
            | SPFEI_FLAGCHECK;
        if let Err(e) = event_source.SetInterest(interest, interest) {
            log_msg(&format!("SetInterest failed: {e}"));
            return None;
        }

        let grammar: ISpRecoGrammar = match context.CreateGrammar(1) {
            Ok(g) => g,
            Err(e) => {
                log_msg(&format!("CreateGrammar failed: {e}"));
                return None;
            }
        };

        if let Err(e) = grammar.LoadDictation(PCWSTR::null(), SPLO_STATIC) {
            log_msg(&format!("LoadDictation failed: {e}"));
            return None;
        }

        let _ = grammar.SetDictationState(SPRS_INACTIVE);
        let _ = recognizer.SetRecoState(SPRST_INACTIVE);

        log_msg("SAPI 5 offline engine ready (default Windows microphone attached).");
        Some(SapiEngine {
            recognizer,
            event_source,
            grammar,
        })
    }
}

fn drain_sapi_events(
    event_source: &ISpEventSource,
    finalized: &mut Vec<String>,
    hypothesis: &mut String,
    update_pill: bool,
) {
    assert_eq!(
        std::mem::size_of::<RawSpEvent>(),
        std::mem::size_of::<SPEVENT>()
    );

    loop {
        let mut raw = RawSpEvent::default();
        let mut fetched = 0u32;

        let ok = unsafe {
            event_source.GetEvents(
                1,
                &mut raw as *mut RawSpEvent as *mut SPEVENT,
                &mut fetched,
            )
        };
        if ok.is_err() || fetched == 0 {
            break;
        }

        match raw.event_id {
            SPEI_SOUND_START => {
                if update_pill {
                    set_pill_status(PillKind::Hearing, "Hearing you...", 0);
                }
            }
            SPEI_HYPOTHESIS => {
                if raw.param_type == SPET_LPARAM_IS_OBJECT && raw.lparam != 0 {
                    let txt = extract_and_release_text(raw.lparam);
                    if !txt.is_empty() {
                        *hypothesis = txt.clone();
                        if update_pill {
                            set_pill_status(PillKind::Hearing, &txt, 0);
                        }
                    }
                }
            }
            SPEI_RECOGNITION => {
                if raw.param_type == SPET_LPARAM_IS_OBJECT && raw.lparam != 0 {
                    let txt = extract_and_release_text(raw.lparam);
                    if !txt.is_empty() {
                        finalized.push(txt.clone());
                        hypothesis.clear();
                        if update_pill {
                            set_pill_status(PillKind::Hearing, &txt, 0);
                        }
                    }
                }
            }
            _ => {
                if (raw.param_type == SPET_LPARAM_IS_OBJECT
                    || raw.param_type == SPET_LPARAM_IS_TOKEN)
                    && raw.lparam != 0
                {
                    unsafe {
                        let _ = IUnknown::from_raw(raw.lparam as *mut c_void);
                    }
                }
            }
        }
    }
}

fn extract_and_release_text(lparam: isize) -> String {
    unsafe {
        let reco_result = ISpRecoResult::from_raw(lparam as *mut c_void);
        let Ok(phrase) = reco_result.cast::<ISpPhrase>() else {
            return String::new();
        };
        let mut ptr = PWSTR::null();
        if phrase
            .GetText(u32::MAX, u32::MAX, true, &mut ptr, None)
            .is_ok()
            && !ptr.is_null()
        {
            let text = ptr.to_string().unwrap_or_default().trim().to_string();
            CoTaskMemFree(Some(ptr.0 as *const c_void));
            text
        } else {
            String::new()
        }
    }
}
