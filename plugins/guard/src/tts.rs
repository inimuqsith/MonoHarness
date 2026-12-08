//! Speech output for the visitor (Libra-TTS sidecar, a local command, or a log line).

use std::process::Command;
use std::time::Duration;

use crate::config::{GuardConfig, TtsBackend};

/// Speaks text to the visitor; returns once playback finished (or failed).
pub trait Speaker: Send {
    fn speak(&mut self, text: &str) -> Result<(), String>;
}

/// Logs utterances to stderr only.
#[derive(Debug, Default)]
pub struct LogSpeaker;

impl Speaker for LogSpeaker {
    fn speak(&mut self, text: &str) -> Result<(), String> {
        eprintln!("[body-guard tts] {text}");
        Ok(())
    }
}

/// Collects utterances in memory (tests).
#[derive(Debug, Default, Clone)]
pub struct MemorySpeaker {
    pub spoken: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
}

impl Speaker for MemorySpeaker {
    fn speak(&mut self, text: &str) -> Result<(), String> {
        self.spoken
            .lock()
            .map_err(|_| "speaker lock poisoned".to_owned())?
            .push(text.to_owned());
        Ok(())
    }
}

/// Runs an argv template with `{text}` substituted (no shell involved).
#[derive(Debug)]
pub struct CommandSpeaker {
    argv: Vec<String>,
}

impl Speaker for CommandSpeaker {
    fn speak(&mut self, text: &str) -> Result<(), String> {
        let Some((prog, args)) = self.argv.split_first() else {
            return Err("tts_command is empty".to_owned());
        };
        let status = Command::new(prog)
            .args(args.iter().map(|a| a.replace("{text}", text)))
            .status()
            .map_err(|e| format!("tts command '{prog}' failed to start: {e}"))?;
        if status.success() {
            Ok(())
        } else {
            Err(format!("tts command '{prog}' exited with {status}"))
        }
    }
}

/// POSTs `{text, voice, style}` to the Libra-TTS sidecar, which synthesizes and plays.
pub struct HttpSpeaker {
    client: reqwest::blocking::Client,
    url: String,
    voice: String,
    style: String,
}

impl Speaker for HttpSpeaker {
    fn speak(&mut self, text: &str) -> Result<(), String> {
        let resp = self
            .client
            .post(&self.url)
            .json(&serde_json::json!({
                "text": text,
                "voice": self.voice,
                "style": self.style,
                "lang": "id",
            }))
            .send()
            .map_err(|e| format!("tts sidecar unreachable at {}: {e}", self.url))?;
        if resp.status().is_success() {
            Ok(())
        } else {
            Err(format!("tts sidecar returned HTTP {}", resp.status()))
        }
    }
}

/// Builds the configured speaker.
pub fn build_speaker(cfg: &GuardConfig) -> Result<Box<dyn Speaker>, String> {
    Ok(match cfg.tts_backend {
        TtsBackend::Log => Box::new(LogSpeaker),
        TtsBackend::Command => Box::new(CommandSpeaker {
            argv: cfg.tts_command.clone(),
        }),
        TtsBackend::Http => Box::new(HttpSpeaker {
            client: reqwest::blocking::Client::builder()
                .timeout(Duration::from_secs(cfg.tts_timeout_secs.max(1)))
                .build()
                .map_err(|e| format!("tts http client: {e}"))?,
            url: cfg.tts_url.clone(),
            voice: cfg.tts_voice.clone(),
            style: cfg.tts_style.clone(),
        }),
    })
}
