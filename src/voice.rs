use crate::actions::{self, AppConfig};
use crate::log_msg;
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;
use windows::Foundation::TypedEventHandler;
use windows::Media::SpeechRecognition::{
    SpeechContinuousRecognitionResultGeneratedEventArgs, SpeechContinuousRecognitionSession,
    SpeechRecognitionHypothesisGeneratedEventArgs, SpeechRecognizer,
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
        let mut engine = init_recognizer(Arc::clone(&buffer));
        let mut listening = false;

        while let Ok(cmd) = rx.recv() {
            match cmd {
                VoiceCmd::Start => {
                    if listening {
                        continue;
                    }
                    if engine.is_none() {
                        engine = init_recognizer(Arc::clone(&buffer));
                    }
                    if let Some((_, ref session)) = engine {
                        if let Ok(mut b) = buffer.lock() {
                            b.finalized.clear();
                            b.hypothesis.clear();
                        }
                        match session.StartAsync().and_then(|op| op.get()) {
                            Ok(()) => {
                                listening = true;
                            }
                            Err(e) => {
                                log_msg(&format!(
                                    "Speech StartAsync failed: {e}. Check Settings -> Privacy & security -> Speech -> Online speech recognition."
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
                        let _ = session.StopAsync().and_then(|op| op.get());
                    }
                    // Allow final ResultGenerated event to flush
                    thread::sleep(Duration::from_millis(120));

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
                    }
                }

                VoiceCmd::Cancel => {
                    if listening {
                        listening = false;
                        if let Some((_, ref session)) = engine {
                            let _ = session.CancelAsync().and_then(|op| op.get());
                        }
                    }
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

    // Capture finalized speech chunks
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

    // Capture live hypothesis so quick releases never drop short commands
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
                        if let Ok(mut b) = buf_hyp.lock() {
                            b.hypothesis = s;
                        }
                    }
                }
            }
        }
        Ok(())
    }));

    log_msg("Microsoft SpeechRecognizer ready.");
    Some((recognizer, session))
}