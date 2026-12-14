use crate::actions::{self, AppConfig};
use crate::log_msg;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;
use windows::Foundation::TypedEventHandler;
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

        let buffer = Arc::new(Mutex::new(TranscriptBuffer::default()));
        let session_done = Arc::new(AtomicBool::new(true));
        let mut engine = init_recognizer(Arc::clone(&buffer), Arc::clone(&session_done));
        let mut listening = false;

        while let Ok(cmd) = rx.recv() {
            match cmd {
                VoiceCmd::Start => {
                    if listening {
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
                                log_msg("Listening started...");
                            }
                            Err(e) => {
                                session_done.store(true, Ordering::SeqCst);
                                log_msg(&format!(
                                    "Speech StartAsync failed ({e}). Enable Settings -> Privacy -> Speech (Online speech recognition) & Microphone."
                                ));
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

                    // Wait up to 1.5s for Microsoft's final transcript & Completed event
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

fn init_recognizer(
    buffer: Arc<Mutex<TranscriptBuffer>>,
    session_done: Arc<AtomicBool>,
) -> Option<(SpeechRecognizer, SpeechContinuousRecognitionSession)> {
    let recognizer = match SpeechRecognizer::new() {
        Ok(r) => r,
        Err(e) => {
            log_msg(&format!("Failed to create SpeechRecognizer: {e}"));
            return None;
        }
    };

    if let Err(e) = recognizer.CompileConstraintsAsync().and_then(|op| op.get()) {
        log_msg(&format!("CompileConstraintsAsync failed: {e}"));
        return None;
    }

    let session = match recognizer.ContinuousRecognitionSession() {
        Ok(s) => s,
        Err(e) => {
            log_msg(&format!("Failed to get ContinuousRecognitionSession: {e}"));
            return None;
        }
    };

    // Finalized speech chunks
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

    // Live hypothesis while speaking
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

    // Session completion & silent-error reporting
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
