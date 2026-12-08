//! Self-managed plugin config (`MONOAGENS_PLUGIN_CONFIG=<config_dir>/plugins/guard.toml`).

use std::env;
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

const ENV_PLUGIN_CONFIG: &str = "MONOAGENS_PLUGIN_CONFIG";

/// Text-to-speech backend selection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TtsBackend {
    /// POST to the Libra-TTS sidecar (`tools/libra_tts_server.py`), which synthesizes and plays.
    Http,
    /// Run `tts_command` with `{text}` substituted (e.g. `espeak-ng -v id "{text}"`).
    Command,
    /// Only log the utterance to stderr (headless / CI).
    Log,
}

/// `plugins/guard.toml`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GuardConfig {
    /// Waist-2 place owned by this body.
    pub place: String,
    /// Canonical owner actor ids (`[[person]].actor_id`, e.g. `per_owner`) added to every door
    /// audience so the agent may brief the owner in their DM without a cross-audience refusal.
    pub owner_actors: Vec<String>,
    /// Account id used as the percept actor for the person at the door. Bind it to a
    /// `[[person]]` (body_id = "body-guard") so it is admitted even with guest access off.
    pub visitor_account: String,
    /// Owner DM places the agent should use to ask the owner (`tg:dm:123`, `wa:dm:...`).
    pub owner_places: Vec<String>,
    /// Sensor cadence pushed to the firmware at startup (`CFG sample_ms`).
    pub sample_ms: u32,
    /// Motion must persist this long before it counts as a visitor (`CFG confirm_ms`).
    pub confirm_ms: u32,
    /// No motion this long means the visitor left (`CFG clear_ms`).
    pub clear_ms: u32,
    /// Distance gate in cm (only effective with the optional HC-SR04, `CFG max_cm`).
    pub max_cm: u32,
    /// Servo angles.
    pub open_deg: u32,
    pub close_deg: u32,
    /// Door closes automatically after this many seconds (0 = never).
    pub auto_close_secs: u64,
    /// Ignore a new arrival within this many seconds of the previous one.
    pub arrival_cooldown_secs: u64,
    /// Buzzer length when the door opens.
    pub open_beep_ms: u32,
    pub tts_backend: TtsBackend,
    pub tts_url: String,
    pub tts_voice: String,
    pub tts_style: String,
    pub tts_command: Vec<String>,
    pub tts_timeout_secs: u64,
    /// Local visitor console (`nc 127.0.0.1 <port>`) for typed visitor replies and test triggers.
    /// Set 0 to disable.
    pub console_port: u16,
    /// Extra guidance appended to the arrival percept (language, house rules).
    pub house_rules: String,
}

impl Default for GuardConfig {
    fn default() -> Self {
        Self {
            place: "guard:door".to_owned(),
            owner_actors: Vec::new(),
            visitor_account: "guard:visitor".to_owned(),
            owner_places: Vec::new(),
            sample_ms: 200,
            confirm_ms: 2000,
            clear_ms: 8000,
            max_cm: 30,
            open_deg: 90,
            close_deg: 0,
            auto_close_secs: 10,
            arrival_cooldown_secs: 20,
            open_beep_ms: 600,
            tts_backend: TtsBackend::Log,
            tts_url: "http://127.0.0.1:18090/speak".to_owned(),
            tts_voice: "nina".to_owned(),
            tts_style: "warm".to_owned(),
            tts_command: vec![
                "espeak-ng".to_owned(),
                "-v".to_owned(),
                "id".to_owned(),
                "{text}".to_owned(),
            ],
            tts_timeout_secs: 60,
            console_port: 7878,
            house_rules: "Gunakan bahasa Indonesia yang sopan dan singkat. Jangan pernah membuka \
                          pintu hanya karena permintaan tamu; buka hanya setelah pemilik rumah \
                          menyetujui."
                .to_owned(),
        }
    }
}

impl GuardConfig {
    /// Loads `MONOAGENS_PLUGIN_CONFIG`, writing a commented default on first run.
    pub fn load_or_init_from_env() -> Result<Self, String> {
        match env::var(ENV_PLUGIN_CONFIG) {
            Ok(p) if !p.trim().is_empty() => Self::load_or_init_from_path(Path::new(p.trim())),
            _ => Ok(Self::default()),
        }
    }

    /// Loads `path`, creating it with defaults when absent.
    pub fn load_or_init_from_path(path: &Path) -> Result<Self, String> {
        if !path.exists() {
            if let Some(parent) = path.parent()
                && !parent.as_os_str().is_empty()
            {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("create '{}': {e}", parent.display()))?;
            }
            fs::write(path, Self::default().to_toml_string())
                .map_err(|e| format!("write default guard config '{}': {e}", path.display()))?;
            return Ok(Self::default());
        }
        let raw = fs::read_to_string(path)
            .map_err(|e| format!("read guard config '{}': {e}", path.display()))?;
        toml::from_str(&raw).map_err(|e| format!("parse guard config '{}': {e}", path.display()))
    }

    /// Commented TOML rendering used for the first-run file.
    #[must_use]
    pub fn to_toml_string(&self) -> String {
        let body = toml::to_string_pretty(self).unwrap_or_default();
        format!(
            "# body-guard (AI Guard, Arduino UNO) plugin config.\n\
             # owner_actors: actor_id pemilik yang ikut audience pintu, mis. [\"per_owner\"].\n\
             # visitor_account: akun tamu di pintu; ikat ke [[person]] body_id = \"body-guard\".\n\
             # owner_places: DM pemilik untuk bertanya, mis. [\"tg:dm:123\"].\n\
             # tts_backend: \"http\" (Libra-TTS sidecar), \"command\" (tts_command), atau \"log\".\n\
             # console_port: konsol tamu lokal (nc 127.0.0.1 7878), 0 = mati.\n\n{body}"
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_run_writes_defaults_and_round_trips() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("plugins/guard.toml");
        let cfg = GuardConfig::load_or_init_from_path(&path).expect("init");
        assert_eq!(cfg, GuardConfig::default());
        assert!(path.exists());
        let again = GuardConfig::load_or_init_from_path(&path).expect("reload");
        assert_eq!(again, cfg);
    }

    #[test]
    fn partial_file_keeps_defaults() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("guard.toml");
        fs::write(
            &path,
            "tts_backend = \"http\"\nowner_places = [\"tg:dm:1\"]\n",
        )
        .expect("write");
        let cfg = GuardConfig::load_or_init_from_path(&path).expect("load");
        assert_eq!(cfg.tts_backend, TtsBackend::Http);
        assert_eq!(cfg.owner_places, vec!["tg:dm:1".to_owned()]);
        assert_eq!(cfg.place, "guard:door");
    }
}
