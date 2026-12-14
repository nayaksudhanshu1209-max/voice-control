use crate::actions::{self, AppConfig};
use crate::log_msg;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;
use windows::core::HSTRING;
use windows::Foundation::TypedEventHandler;
use windows::Globalization::Language;
use windows::Media::SpeechRecognition::{
    SpeechContinuousRecognitionCompletedEventArgs,
    SpeechContinuousRecognitionResultGeneratedEventArgs, SpeechContinuousRecognitionSession,
    SpeechRecognitionHypothesisGeneratedEventArgs, SpeechRecognitionResultStatus, SpeechRecognizer,
};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};

pub enum VoiceCmd {
    Start,
    Stop,
    Cancel,
    Shutdown,
}

#[derive(Default)]
struct TranscriptBuffer {
    finalized: Vec<String>,
    hypothesis: String,
}

pub fn spawn_voice_worker(config: AppConfig) -> Sender<VoiceCmd> {
    let (tx, rx) = mpsc::channel::<VoiceCmd>();

    thread::spawn(move || {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }

        let app_index = actions::build_app_index();
        log_msg(&format!("Indexed {} Start Menu apps.", app_index.len()));

        if !config.hybrid_microsoft_online {
            log_msg("hybrid_microsoft_online is false in commands.json; WinRT online speech disabled.");
        }

        let buffer = Arc::new(Mutex::new(TranscriptBuffer::default()));
        let session_done = Arc::new(AtomicBool::new(true));
        let mut engine = if config.hybrid_microsoft_online {
            init_recognizer(Arc::clone(&buffer), Arc::clone(&session_done))
        } else {
            None
        };
        let mut listening = false;

        while let Ok(cmd) = rx.recv() {
            match cmd {
                VoiceCmd::Start => {
                    if listening || !config.hybrid_microsoft_online {
                        continue;
                    }
                    if engine.is_none() {
                        engine = init_recognizer(Arc::clone(&buffer), Arc::clone(&session_done));
                    }
                    if let Some((_, ref session)) = engine {
                        if let Ok(mut b) = buffer.lock() {
                            b.finalized.clear();
                            b.hypothesis.clear();
                        }
                        session_done.store(false, Ordering::SeqCst);

                        match session.StartAsync().and_then(|op| op.get()) {
                            Ok(()) => {
                                listening = true;
                                log_msg("Listening started (mic active)...");
                            }
                            Err(e) => {
                                session_done.store(true, Ordering::SeqCst);
                                let code = e.code().0 as u32;
                                if code == 0x80045509 {
                                    log_msg("Speech blocked (0x80045509): Turn ON Settings -> Privacy -> Speech -> Online speech recognition.");
                                } else {
                                    log_msg(&format!("Speech StartAsync failed (0x{code:08X}): {e}"));
                                }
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

                    if let Some((_, ref session)) = engine {
                        if let Err(e) = session.StopAsync().and_then(|op| op.get()) {
                            log_msg(&format!("Speech StopAsync error: {e}"));
                        }
                    }

                    // Wait up to 1.5s for final transcript & Completed event
                    for _ in 0..50 {
                        if session_done.load(Ordering::SeqCst) {
                            break;
                        }
                        thread::sleep(Duration::from_millis(30));
                    }

                    let spoken = if let Ok(mut b) = buffer.lock() {
                        let text = if !b.finalized.is_empty() {
                            b.finalized.join(" ")
                        } else {
                            b.hypothesis.clone()
                        };
                        b.finalized.clear();
                        b.hypothesis.clear();
                        text.trim().to_string()
                    } else {
                        String::new()
                    };

                    if !spoken.is_empty() {
                        log_msg(&format!("Heard: \"{spoken}\""));
                        actions::execute_command(&spoken, &config, &app_index);
                    } else {
                        log_msg("Listening stopped: nothing recognized.");
                    }
                }

                VoiceCmd::Cancel => {
                    if listening {
                        listening = false;
                        if let Some((_, ref session)) = engine {
                            let _ = session.CancelAsync().and_then(|op| op.get());
                        }
                    }
                    session_done.store(true, Ordering::SeqCst);
                    if let Ok(mut b) = buffer.lock() {
                        b.finalized.clear();
                        b.hypothesis.clear();
                    }
                }

                VoiceCmd::Shutdown => {
                    if listening {
                        if let Some((_, ref session)) = engine {
                            let _ = session.CancelAsync().and_then(|op| op.get());
                        }
                    }
                    break;
                }
            }
        }
    });

    tx
}

fn create_and_compile_recognizer() -> Option<SpeechRecognizer> {
    if let Ok(sys_lang) = SpeechRecognizer::SystemSpeechLanguage() {
        if let Ok(tag) = sys_lang.LanguageTag() {
            log_msg(&format!("System speech language: {tag}"));
        }
    }

    // Try system default speech language first
    if let Ok(rec) = SpeechRecognizer::new() {
        match rec.CompileConstraintsAsync().and_then(|op| op.get()) {
            Ok(res) => {
                let status = res.Status().unwrap_or(SpeechRecognitionResultStatus::Unknown);
                if status == SpeechRecognitionResultStatus::Success {
                    return Some(rec);
                }
                log_msg(&format!(
                    "Default language compile status: {} — falling back to en-US.",
                    status_name(status)
                ));
            }
            Err(e) => {
                log_msg(&format!(
                    "Default language compile failed (0x{:08X}): {e} — falling back to en-US.",
                    e.code().0 as u32
                ));
            }
        }
    }

    // Fallback: explicitly create an en-US recognizer
    let lang = Language::CreateLanguage(&HSTRING::from("en-US")).ok()?;
    let rec = match SpeechRecognizer::Create(&lang) {
        Ok(r) => r,
        Err(e) => {
            log_msg(&format!("Failed to create en-US SpeechRecognizer: {e}"));
            return None;
        }
    };

    match rec.CompileConstraintsAsync().and_then(|op| op.get()) {
        Ok(res) => {
            let status = res.Status().unwrap_or(SpeechRecognitionResultStatus::Unknown);
            if status == SpeechRecognitionResultStatus::Success {
                log_msg("Compiled en-US speech recognizer successfully.");
                Some(rec)
            } else {
                log_msg(&format!("en-US compile failed: {}", status_name(status)));
                None
            }
        }
        Err(e) => {
            log_msg(&format!(
                "en-US CompileConstraintsAsync error (0x{:08X}): {e}",
                e.code().0 as u32
            ));
            None
        }
    }
}

fn init_recognizer(
    buffer: Arc<Mutex<TranscriptBuffer>>,
    session_done: Arc<AtomicBool>,
) -> Option<(SpeechRecognizer, SpeechContinuousRecognitionSession)> {
    let recognizer = create_and_compile_recognizer()?;

    let session = match recognizer.ContinuousRecognitionSession() {
        Ok(s) => s,
        Err(e) => {
            log_msg(&format!("Failed to get ContinuousRecognitionSession: {e}"));
            return None;
        }
    };

    let buf_final = Arc::clone(&buffer);
    let _ = session.ResultGenerated(&TypedEventHandler::<
        SpeechContinuousRecognitionSession,
        SpeechContinuousRecognitionResultGeneratedEventArgs,
    >::new(move |_, args| {
        if let Some(a) = args {
            if let Ok(res) = a.Result() {
                if let Ok(txt) = res.Text() {
                    let s = txt.to_string();
                    if !s.trim().is_empty() {
                        log_msg(&format!("Final chunk: \"{s}\""));
                        if let Ok(mut b) = buf_final.lock() {
                            b.finalized.push(s);
                            b.hypothesis.clear();
                        }
                    }
                }
            }
        }
        Ok(())
    }));

    let buf_hyp = Arc::clone(&buffer);
    let _ = recognizer.HypothesisGenerated(&TypedEventHandler::<
        SpeechRecognizer,
        SpeechRecognitionHypothesisGeneratedEventArgs,
    >::new(move |_, args| {
        if let Some(a) = args {
            if let Ok(hyp) = a.Hypothesis() {
                if let Ok(txt) = hyp.Text() {
                    let s = txt.to_string();
                    if !s.trim().is_empty() {
                        log_msg(&format!("Partial: \"{s}\""));
                        if let Ok(mut b) = buf_hyp.lock() {
                            b.hypothesis = s;
                        }
                    }
                }
            }
        }
        Ok(())
    }));

    let done_flag = Arc::clone(&session_done);
    let _ = session.Completed(&TypedEventHandler::<
        SpeechContinuousRecognitionSession,
        SpeechContinuousRecognitionCompletedEventArgs,
    >::new(move |_, args| {
        done_flag.store(true, Ordering::SeqCst);
        if let Some(a) = args {
            if let Ok(status) = a.Status() {
                log_msg(&format!("Session completed: {}", status_name(status)));
            }
        }
        Ok(())
    }));

    log_msg("Microsoft SpeechRecognizer ready.");
    Some((recognizer, session))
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