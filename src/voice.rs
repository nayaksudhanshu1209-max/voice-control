use crate::actions::{self, AppConfig};
use crate::log_msg;
use crate::overlay::{set_pill_status, PillKind};
use std::collections::HashMap;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::PathBuf;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use windows::core::HSTRING;
use windows::Foundation::{AsyncStatus, IAsyncOperation, TimeSpan, TypedEventHandler};
use windows::Globalization::Language;
use windows::Media::SpeechRecognition::{
    SpeechRecognitionHypothesisGeneratedEventArgs, SpeechRecognitionResult,
    SpeechRecognitionResultStatus, SpeechRecognizer,
};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};

pub enum VoiceCmd {
    Start,
    Stop,
    Cancel,
    Shutdown,
}

pub fn spawn_voice_worker(config: AppConfig) -> Sender<VoiceCmd> {
    let (tx, rx) = mpsc::channel::<VoiceCmd>();

    thread::spawn(move || {
        let _ = catch_unwind(AssertUnwindSafe(move || {
            unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            }

            let app_index = actions::build_app_index();
            log_msg(&format!("Indexed {} Start Menu apps.", app_index.len()));

            let hypothesis = Arc::new(Mutex::new(String::new()));
            let mut recognizer: Option<SpeechRecognizer> = None;
            let mut active_op: Option<IAsyncOperation<SpeechRecognitionResult>> = None;

            loop {
                let next_cmd = if active_op.is_some() {
                    match rx.recv_timeout(Duration::from_millis(25)) {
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

                if let Some(ref op) = active_op {
                    if op.Status().unwrap_or(AsyncStatus::Error) != AsyncStatus::Started {
                        if let Some(finished) = active_op.take() {
                            finish_recognition(finished, &hypothesis, &config, &app_index);
                        }
                    }
                }

                let Some(cmd) = next_cmd else {
                    continue;
                };

                match cmd {
                    VoiceCmd::Start => {
                        if let Some(old) = active_op.take() {
                            let _ = old.Cancel();
                        }
                        if !config.hybrid_microsoft_online {
                            set_pill_status(PillKind::Warning, "Speech disabled in config", 1200);
                            continue;
                        }
                        if recognizer.is_none() {
                            set_pill_status(PillKind::Listening, "Starting mic...", 0);
                            recognizer = init_recognizer(Arc::clone(&hypothesis));
                            if recognizer.is_some() {
                                set_pill_status(PillKind::Listening, "Listening...", 0);
                            }
                        }
                        let Some(ref rec) = recognizer else {
                            set_pill_status(
                                PillKind::Blocked,
                                "Speech init failed (Open Log)",
                                1800,
                            );
                            continue;
                        };

                        if let Ok(mut h) = hypothesis.lock() {
                            h.clear();
                        }

                        match rec.RecognizeAsync() {
                            Ok(op) => {
                                active_op = Some(op);
                                log_msg("RecognizeAsync started...");
                            }
                            Err(e) => {
                                let code = e.code().0 as u32;
                                log_msg(&format!("RecognizeAsync failed (0x{code:08X}): {e}"));
                                show_speech_error_pill(code);
                                recognizer = None;
                            }
                        }
                    }

                    VoiceCmd::Stop => {
                        let Some(op) = active_op.take() else {
                            continue;
                        };

                        if let Some(ref rec) = recognizer {
                            let _ = rec.StopRecognitionAsync();
                        }

                        set_pill_status(PillKind::Hearing, "Processing...", 0);

                        let deadline = Instant::now() + Duration::from_millis(900);
                        while op.Status().unwrap_or(AsyncStatus::Error) == AsyncStatus::Started
                            && Instant::now() < deadline
                        {
                            thread::sleep(Duration::from_millis(20));
                        }

                        if op.Status().unwrap_or(AsyncStatus::Error) == AsyncStatus::Started {
                            let _ = op.Cancel();
                            log_msg("Stop timeout reached; using live hypothesis.");
                        }

                        finish_recognition(op, &hypothesis, &config, &app_index);
                    }

                    VoiceCmd::Cancel => {
                        if let Some(op) = active_op.take() {
                            let _ = op.Cancel();
                        }
                        if let Ok(mut h) = hypothesis.lock() {
                            h.clear();
                        }
                    }

                    VoiceCmd::Shutdown => {
                        if let Some(op) = active_op.take() {
                            let _ = op.Cancel();
                        }
                        break;
                    }
                }
            }
        }));
    });

    tx
}

fn finish_recognition(
    op: IAsyncOperation<SpeechRecognitionResult>,
    hypothesis: &Arc<Mutex<String>>,
    config: &AppConfig,
    app_index: &HashMap<String, PathBuf>,
) {
    let status = op.Status().unwrap_or(AsyncStatus::Error);
    let mut spoken = String::new();

    match status {
        AsyncStatus::Completed => match op.GetResults() {
            Ok(res) => {
                let res_status = res.Status().unwrap_or(SpeechRecognitionResultStatus::Unknown);
                if res_status != SpeechRecognitionResultStatus::Success {
                    log_msg(&format!("Speech result status: {}", status_name(res_status)));
                }
                if let Ok(txt) = res.Text() {
                    spoken = txt.to_string().trim().to_string();
                }
            }
            Err(e) => {
                let code = e.code().0 as u32;
                log_msg(&format!("GetResults failed (0x{code:08X}): {e}"));
                show_speech_error_pill(code);
                return;
            }
        },
        AsyncStatus::Error => match op.GetResults() {
            Err(e) => {
                let code = e.code().0 as u32;
                log_msg(&format!("RecognizeAsync async error (0x{code:08X}): {e}"));
                show_speech_error_pill(code);
                return;
            }
            Ok(_) => {
                log_msg("RecognizeAsync ended with AsyncStatus::Error (no HRESULT).");
                set_pill_status(PillKind::Blocked, "Speech error (Open Log)", 1800);
                return;
            }
        },
        AsyncStatus::Canceled => {
            log_msg("RecognizeAsync canceled.");
        }
        _ => {
            log_msg("RecognizeAsync ended in unexpected state.");
        }
    }

    if spoken.is_empty() {
        if let Ok(h) = hypothesis.lock() {
            if !h.trim().is_empty() {
                spoken = h.trim().to_string();
            }
        }
    }

    if let Ok(mut h) = hypothesis.lock() {
        h.clear();
    }

    if spoken.is_empty() {
        log_msg("Nothing recognized.");
        set_pill_status(PillKind::Warning, "No voice heard", 1000);
        return;
    }

    log_msg(&format!("Heard: \"{spoken}\""));
    let matched = actions::execute_command(&spoken, config, app_index);
    if matched {
        set_pill_status(PillKind::Success, &format!("✓ {spoken}"), 1100);
    } else {
        set_pill_status(PillKind::Warning, &format!("? {spoken}"), 1400);
    }
}

fn show_speech_error_pill(code: u32) {
    match code {
        0x80045509 => set_pill_status(PillKind::Blocked, "Enable Online Speech", 2200),
        0x80070005 => set_pill_status(PillKind::Blocked, "Allow Mic in Privacy", 2200),
        _ => set_pill_status(PillKind::Blocked, &format!("Err 0x{code:08X}"), 2200),
    }
}

fn init_recognizer(hypothesis: Arc<Mutex<String>>) -> Option<SpeechRecognizer> {
    let rec = create_and_compile_recognizer()?;

    if let Ok(timeouts) = rec.Timeouts() {
        let _ = timeouts.SetInitialSilenceTimeout(TimeSpan {
            Duration: 40_000_000, // 4.0s
        });
        let _ = timeouts.SetEndSilenceTimeout(TimeSpan {
            Duration: 3_500_000, // 0.35s
        });
        let _ = timeouts.SetBabbleTimeout(TimeSpan { Duration: 0 });
    }

    let hyp_clone = Arc::clone(&hypothesis);
    let _ = rec.HypothesisGenerated(&TypedEventHandler::<
        SpeechRecognizer,
        SpeechRecognitionHypothesisGeneratedEventArgs,
    >::new(move |_, args| {
        if let Some(a) = args {
            if let Ok(hyp) = a.Hypothesis() {
                if let Ok(txt) = hyp.Text() {
                    let s = txt.to_string().trim().to_string();
                    if !s.is_empty() {
                        if let Ok(mut h) = hyp_clone.lock() {
                            *h = s.clone();
                        }
                        set_pill_status(PillKind::Hearing, &s, 0);
                    }
                }
            }
        }
        Ok(())
    }));

    log_msg("Microsoft SpeechRecognizer ready.");
    Some(rec)
}

fn create_and_compile_recognizer() -> Option<SpeechRecognizer> {
    if let Ok(sys_lang) = SpeechRecognizer::SystemSpeechLanguage() {
        if let Ok(tag) = sys_lang.LanguageTag() {
            log_msg(&format!("System speech language: {tag}"));
        }
    }

    if let Ok(rec) = SpeechRecognizer::new() {
        if let Ok(res) = rec.CompileConstraintsAsync().and_then(|op| op.get()) {
            if res.Status().ok() == Some(SpeechRecognitionResultStatus::Success) {
                return Some(rec);
            }
        }
    }

    let lang = Language::CreateLanguage(&HSTRING::from("en-US")).ok()?;
    let rec = SpeechRecognizer::Create(&lang).ok()?;
    match rec.CompileConstraintsAsync().and_then(|op| op.get()) {
        Ok(res) if res.Status().ok() == Some(SpeechRecognitionResultStatus::Success) => {
            log_msg("Compiled en-US recognizer.");
            Some(rec)
        }
        Ok(res) => {
            log_msg(&format!(
                "en-US compile failed: {}",
                status_name(
                    res.Status()
                        .unwrap_or(SpeechRecognitionResultStatus::Unknown)
                )
            ));
            None
        }
        Err(e) => {
            log_msg(&format!("en-US compile error: {e}"));
            None
        }
    }
}

fn status_name(s: SpeechRecognitionResultStatus) -> &'static str {
    match s {
        SpeechRecognitionResultStatus::Success => "Success",
        SpeechRecognitionResultStatus::TopicLanguageNotSupported => "TopicLanguageNotSupported",
        SpeechRecognitionResultStatus::GrammarLanguageMismatch => "GrammarLanguageMismatch",
        SpeechRecognitionResultStatus::GrammarCompilationFailure => "GrammarCompilationFailure",
        SpeechRecognitionResultStatus::AudioQualityFailure => "AudioQualityFailure",
        SpeechRecognitionResultStatus::UserCanceled => "UserCanceled",
        SpeechRecognitionResultStatus::TimeoutExceeded => "TimeoutExceeded",
        SpeechRecognitionResultStatus::PauseLimitExceeded => "PauseLimitExceeded",
        SpeechRecognitionResultStatus::NetworkFailure => "NetworkFailure",
        SpeechRecognitionResultStatus::MicrophoneUnavailable => "MicrophoneUnavailable",
        _ => "Unknown",
    }
}
