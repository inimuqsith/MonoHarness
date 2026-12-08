//! `body-guard`: AI Guard door body for an Arduino UNO (PIR HC-SR501, servo SG90, green/red LED,
//! buzzer, LCD 16x2 I2C) speaking Indonesian to the visitor through TTS.
//!
//! The body is a plain Waist-2 plugin — no core changes. It owns one place (`guard:door`):
//! - sensor/visitor input becomes `percept/emit` on that place (the agent wakes and talks);
//! - `chat.speak` on that place is spoken aloud (Libra-TTS sidecar / command / log) and shown
//!   on the LCD;
//! - `guard.door_open`, `guard.door_close`, `guard.alarm`, `guard.lcd`, `guard.status` drive the
//!   hardware. Who may open the door is decided by the gateway's RBAC/Valve, not by this body.

#![forbid(unsafe_code)]

pub mod config;
pub mod link;
pub mod proto;
pub mod tts;

use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use monoagens_body_kit::{capability_schema_hash, make_refused_receipt, make_terminal_receipt};
use monoagens_body_sdk::{
    ActionCancelParams, ActionCancelResult, ActionExecuteParams, ActionExecuteResult, ActorId,
    ApprovalResolveParams, ApprovalResolveResult, Audience, BodyDiscoverParams, BodyDiscoverResult,
    BodyHandler, BodyId, CURRENT_PROTOCOL_VERSION, CapabilityDescriptor, CapabilityFlags,
    CapabilityId, ChannelId, CorrelationId, OpaquePayload, OriginActor, Percept, PerceptEmitParams,
    PerceptEmitResult, PlaceId, Receipt, ReceiptOutcome, Taint, TerminationReason, Time,
    Waist2Error, Waist2Headers, sort_capabilities,
};
use serde::Deserialize;
use serde_json::{Value, json};

pub use config::{GuardConfig, TtsBackend};
pub use link::{ArduinoLink, SerialLink, SimLink};
pub use proto::{ArduinoCommand, ArduinoEvent, wrap_lcd};
pub use tts::{LogSpeaker, MemorySpeaker, Speaker, build_speaker};

/// Default Waist-2 body id.
pub const DEFAULT_BODY_ID: &str = "body-guard";

const CAP_SPEAK: &str = "chat.speak";
const CAP_DOOR_OPEN: &str = "guard.door_open";
const CAP_DOOR_CLOSE: &str = "guard.door_close";
const CAP_ALARM: &str = "guard.alarm";
const CAP_LCD: &str = "guard.lcd";
const CAP_STATUS: &str = "guard.status";
const CAP_APPROVAL_PROMPT: &str = "approval.prompt";

/// Milliseconds since the Unix epoch.
#[must_use]
pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

/// Device + visitor state shared by the Waist-2 dispatcher and the serial event pump.
#[derive(Debug, Default, Clone)]
pub struct GuardShared {
    pub firmware: Option<String>,
    pub door_open: Option<bool>,
    pub visitor_present: bool,
    pub visit_started_ms: Option<u64>,
    pub last_arrival_ms: Option<u64>,
    /// Bumped on every open/close command so a stale auto-close timer never fires.
    pub door_epoch: u64,
    pub last_error: Option<String>,
}

/// Shared handle to [`GuardShared`].
pub type SharedState = Arc<Mutex<GuardShared>>;

fn lock(state: &SharedState) -> MutexGuard<'_, GuardShared> {
    state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

static PERCEPT_SEQ: AtomicU64 = AtomicU64::new(0);

/// Builds door percepts with a fixed, configured audience.
#[derive(Debug, Clone)]
pub struct PerceptFactory {
    place: PlaceId,
    visitor: ActorId,
    audience: Audience,
    owner_places: Vec<String>,
    house_rules: String,
}

impl PerceptFactory {
    #[must_use]
    pub fn new(cfg: &GuardConfig) -> Self {
        let visitor = ActorId::new(cfg.visitor_account.clone());
        let mut members = vec![visitor.clone(), ActorId::new("soul")];
        members.extend(cfg.owner_actors.iter().map(|a| ActorId::new(a.clone())));
        Self {
            place: PlaceId::new(cfg.place.clone()),
            visitor,
            audience: Audience::new(members),
            owner_places: cfg.owner_places.clone(),
            house_rules: cfg.house_rules.clone(),
        }
    }

    fn build(&self, event: &str, text: String, addressed: bool, at_ms: u64) -> PerceptEmitParams {
        let seq = PERCEPT_SEQ.fetch_add(1, Ordering::Relaxed);
        let payload = json!({
            "kind": "message",
            "source": "guard",
            "event": event,
            "text": text,
        });
        let mut percept = Percept::minimal(
            self.visitor.clone(),
            self.place.clone(),
            self.audience.clone(),
            Time::from_millis(at_ms),
            OpaquePayload::from_bytes(payload.to_string().into_bytes()),
        );
        percept.origin_actor = Some(OriginActor::new(self.visitor.clone()));
        percept.taint = Taint::Untrusted;
        if addressed {
            percept.addressees = vec![ActorId::new("soul")];
        }
        percept.channel = Some(ChannelId::new(self.place.as_str()));
        percept.correlation_id = Some(CorrelationId::new(format!("guard-{event}-{at_ms}")));
        percept.length = Some(text.len() as u64);
        let headers = Waist2Headers::new(format!("guard-{event}-{at_ms}-{seq}"));
        PerceptEmitParams::from_percept(headers, percept)
    }

    /// Sensor percept: a visitor is standing at the door.
    #[must_use]
    pub fn visitor_arrived(&self, distance_cm: Option<u32>, at_ms: u64) -> PerceptEmitParams {
        let dist = distance_cm.map_or_else(
            || "dalam jangkauan sensor".to_owned(),
            |cm| format!("±{cm} cm dari pintu"),
        );
        let owner = if self.owner_places.is_empty() {
            "pemilik rumah lewat chat pribadinya".to_owned()
        } else {
            format!(
                "pemilik rumah lewat chat pribadinya (places: {})",
                self.owner_places.join(", ")
            )
        };
        let text = format!(
            "[SENSOR PINTU] Sensor gerak PIR mendeteksi seseorang di depan pintu ({dist}). \
             Kamu penjaga pintu rumah. Sapa tamu dengan chat.speak di place {place} (dibacakan \
             lewat speaker), tanyakan nama dan keperluannya. Setelah tahu namanya, tanyakan ke \
             {owner} apakah mengenal tamu ini; teruskan pertanyaan pemilik ke tamu bila perlu. \
             Jika pemilik setuju, panggil guard.door_open di {place} lalu beri tahu tamu. Jika \
             pemilik menolak, sampaikan dengan sopan ke tamu (guard.alarm bila mencurigakan). {rules}",
            place = self.place,
            rules = self.house_rules,
        );
        self.build("visitor_arrived", text, true, at_ms)
    }

    /// The visitor said something (STT transcript or typed on the visitor console).
    #[must_use]
    pub fn visitor_said(&self, said: &str, at_ms: u64) -> PerceptEmitParams {
        self.build(
            "visitor_speech",
            format!("[TAMU DI PINTU] {}", said.trim()),
            true,
            at_ms,
        )
    }

    /// Sensor percept: nobody at the door anymore (context only, not addressed).
    #[must_use]
    pub fn visitor_left(&self, at_ms: u64) -> PerceptEmitParams {
        self.build(
            "visitor_left",
            "[SENSOR PINTU] Tamu sudah tidak terdeteksi di depan pintu.".to_owned(),
            false,
            at_ms,
        )
    }
}

/// Turns Arduino events into shared-state updates, firmware config pushes, and percepts.
pub struct EventPump {
    cfg: GuardConfig,
    link: Arc<dyn ArduinoLink>,
    state: SharedState,
    factory: PerceptFactory,
}

impl EventPump {
    #[must_use]
    pub fn new(cfg: GuardConfig, link: Arc<dyn ArduinoLink>, state: SharedState) -> Self {
        let factory = PerceptFactory::new(&cfg);
        Self {
            cfg,
            link,
            state,
            factory,
        }
    }

    /// Percept factory (shared with the visitor console).
    #[must_use]
    pub fn factory(&self) -> &PerceptFactory {
        &self.factory
    }

    fn push_firmware_config(&self) {
        let c = &self.cfg;
        let cmds = [
            ArduinoCommand::Cfg("sample_ms", c.sample_ms),
            ArduinoCommand::Cfg("confirm_ms", c.confirm_ms),
            ArduinoCommand::Cfg("clear_ms", c.clear_ms),
            ArduinoCommand::Cfg("max_cm", c.max_cm),
            ArduinoCommand::Cfg("open_deg", c.open_deg),
            ArduinoCommand::Cfg("close_deg", c.close_deg),
            ArduinoCommand::Close,
        ];
        for cmd in &cmds {
            if let Err(err) = self.link.send(cmd) {
                eprintln!("[body-guard] firmware config push failed: {err}");
                return;
            }
        }
    }

    /// Handles one event; returns the percepts to emit.
    pub fn handle(&mut self, ev: ArduinoEvent, at_ms: u64) -> Vec<PerceptEmitParams> {
        match ev {
            ArduinoEvent::Hello(fw) => {
                eprintln!("[body-guard] firmware online: {fw}");
                lock(&self.state).firmware = Some(fw);
                self.push_firmware_config();
                Vec::new()
            }
            ArduinoEvent::Door { open } => {
                lock(&self.state).door_open = Some(open);
                Vec::new()
            }
            ArduinoEvent::VisitorArrived { distance_cm } => {
                let mut st = lock(&self.state);
                let cooldown_ms = self.cfg.arrival_cooldown_secs.saturating_mul(1000);
                let recent = st
                    .last_arrival_ms
                    .is_some_and(|t| at_ms.saturating_sub(t) < cooldown_ms);
                let already = st.visitor_present;
                st.visitor_present = true;
                st.last_arrival_ms = Some(at_ms);
                if already || recent {
                    return Vec::new();
                }
                st.visit_started_ms = Some(at_ms);
                drop(st);
                vec![self.factory.visitor_arrived(distance_cm, at_ms)]
            }
            ArduinoEvent::VisitorLeft => {
                let mut st = lock(&self.state);
                if !st.visitor_present {
                    return Vec::new();
                }
                st.visitor_present = false;
                st.visit_started_ms = None;
                drop(st);
                vec![self.factory.visitor_left(at_ms)]
            }
            ArduinoEvent::Error(msg) => {
                eprintln!("[body-guard] firmware error: {msg}");
                lock(&self.state).last_error = Some(msg);
                Vec::new()
            }
            ArduinoEvent::Ack(_) | ArduinoEvent::Pong | ArduinoEvent::Status(_) => Vec::new(),
            ArduinoEvent::Unknown(line) => {
                eprintln!("[body-guard] firmware said: {line}");
                Vec::new()
            }
        }
    }
}

#[derive(Debug, Deserialize)]
struct SpeakPayload {
    text: String,
}

#[derive(Debug, Default, Deserialize)]
struct DoorOpenPayload {
    #[serde(default)]
    auto_close_secs: Option<u64>,
}

#[derive(Debug, Default, Deserialize)]
struct AlarmPayload {
    #[serde(default)]
    duration_ms: Option<u32>,
}

#[derive(Debug, Default, Deserialize)]
struct LcdPayload {
    #[serde(default)]
    line1: Option<String>,
    #[serde(default)]
    line2: Option<String>,
    #[serde(default)]
    text: Option<String>,
}

fn payload_json(params: &ActionExecuteParams) -> Value {
    serde_json::from_slice(params.payload.as_bytes()).unwrap_or(Value::Null)
}

fn speak_text(params: &ActionExecuteParams) -> Option<String> {
    let bytes = params.payload.as_bytes();
    let text = serde_json::from_slice::<SpeakPayload>(bytes)
        .map(|p| p.text)
        .or_else(|_| serde_json::from_slice::<String>(bytes))
        .unwrap_or_else(|_| String::from_utf8_lossy(bytes).into_owned());
    let text = text.trim().to_owned();
    (!text.is_empty()).then_some(text)
}

/// Optional mirror of everything spoken (the visitor console shows it as text).
pub trait SpeechMirror: Send {
    fn mirror(&self, text: &str);
}

/// The Waist-2 body.
pub struct GuardBody {
    body_id: BodyId,
    place: PlaceId,
    cfg: GuardConfig,
    link: Arc<dyn ArduinoLink>,
    speaker: Box<dyn Speaker>,
    mirror: Option<Box<dyn SpeechMirror>>,
    state: SharedState,
    held: HashSet<String>,
    ack_timeout: Duration,
}

impl GuardBody {
    #[must_use]
    pub fn new(
        cfg: GuardConfig,
        link: Arc<dyn ArduinoLink>,
        speaker: Box<dyn Speaker>,
        state: SharedState,
    ) -> Self {
        Self {
            body_id: BodyId::new(DEFAULT_BODY_ID),
            place: PlaceId::new(cfg.place.clone()),
            cfg,
            link,
            speaker,
            mirror: None,
            state,
            held: HashSet::new(),
            ack_timeout: Duration::from_secs(3),
        }
    }

    #[must_use]
    pub fn with_body_id(mut self, body_id: BodyId) -> Self {
        self.body_id = body_id;
        self
    }

    #[must_use]
    pub fn with_mirror(mut self, mirror: Box<dyn SpeechMirror>) -> Self {
        self.mirror = Some(mirror);
        self
    }

    #[must_use]
    pub fn with_ack_timeout(mut self, timeout: Duration) -> Self {
        self.ack_timeout = timeout;
        self
    }

    fn descriptor(
        &self,
        id: &str,
        description: &str,
        schema: Value,
        communicative: bool,
        latency_ms: u64,
    ) -> CapabilityDescriptor {
        CapabilityDescriptor {
            id: CapabilityId::new(id),
            description: description.to_owned(),
            places: vec![self.place.clone()],
            flags: CapabilityFlags {
                communicative,
                identity_changing: false,
                irreversible: false,
                pin_static_core: false,
                gateway_internal: id == CAP_APPROVAL_PROMPT,
            },
            typical_latency_ms: latency_ms,
            capability_schema_hash: capability_schema_hash(&json!({
                "capability": id,
                "input": schema,
            })),
            sensed_effect: None,
        }
    }

    fn descriptors(&self) -> Vec<CapabilityDescriptor> {
        let mut caps = vec![
            self.descriptor(
                CAP_SPEAK,
                "Bicara (suara, bahasa Indonesia) ke tamu yang berdiri di depan pintu rumah; \
                 teks juga tampil di LCD",
                json!({"type":"object","properties":{"text":{"type":"string"}},"required":["text"]}),
                true,
                1500,
            ),
            self.descriptor(
                CAP_DOOR_OPEN,
                "Buka pintu rumah (servo), LED hijau + buzzer; menutup otomatis setelah \
                 auto_close_secs. Hanya setelah pemilik rumah menyetujui tamu",
                json!({"type":"object","properties":{"auto_close_secs":{"type":"integer","minimum":0}}}),
                false,
                800,
            ),
            self.descriptor(
                CAP_DOOR_CLOSE,
                "Tutup dan kunci pintu rumah (servo), LED merah",
                json!({"type":"object","properties":{}}),
                false,
                800,
            ),
            self.descriptor(
                CAP_ALARM,
                "Bunyikan alarm buzzer + LED merah berkedip (tamu ditolak / mencurigakan)",
                json!({"type":"object","properties":{"duration_ms":{"type":"integer"}}}),
                false,
                100,
            ),
            self.descriptor(
                CAP_LCD,
                "Tulis dua baris (16 kolom) di LCD pintu",
                json!({"type":"object","properties":{"line1":{"type":"string"},"line2":{"type":"string"}}}),
                false,
                100,
            ),
            self.descriptor(
                CAP_STATUS,
                "Status penjaga pintu: pintu terbuka/tertutup, ada tamu atau tidak, firmware",
                json!({"type":"object","properties":{}}),
                false,
                10,
            ),
            self.descriptor(
                CAP_APPROVAL_PROMPT,
                "Beri tahu tamu bahwa tindakan sedang menunggu persetujuan pemilik",
                json!({"type":"object"}),
                false,
                100,
            ),
        ];
        sort_capabilities(&mut caps);
        caps
    }

    fn mirror(&self, text: &str) {
        if let Some(m) = &self.mirror {
            m.mirror(text);
        }
    }

    fn say(&mut self, text: &str) -> Result<(), String> {
        let (l1, l2) = wrap_lcd(text);
        if let Err(err) = self.link.send(&ArduinoCommand::Lcd(l1, l2)) {
            eprintln!("[body-guard] LCD update skipped: {err}");
        }
        self.mirror(text);
        self.speaker.speak(text)
    }

    fn wait_door(&self, open: bool) -> bool {
        let deadline = Instant::now() + self.ack_timeout;
        loop {
            if lock(&self.state).door_open == Some(open) {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            thread::sleep(Duration::from_millis(25));
        }
    }

    fn command_door(&self, open: bool) -> Result<u64, String> {
        let epoch = {
            let mut st = lock(&self.state);
            st.door_epoch = st.door_epoch.wrapping_add(1);
            st.door_epoch
        };
        let cmd = if open {
            ArduinoCommand::Open
        } else {
            ArduinoCommand::Close
        };
        self.link.send(&cmd)?;
        if self.wait_door(open) {
            Ok(epoch)
        } else {
            Err(format!(
                "Arduino did not confirm DOOR {} within {} ms",
                if open { "OPEN" } else { "CLOSED" },
                self.ack_timeout.as_millis()
            ))
        }
    }

    fn schedule_auto_close(&self, epoch: u64, secs: u64) {
        if secs == 0 {
            return;
        }
        let link = Arc::clone(&self.link);
        let state = Arc::clone(&self.state);
        let _timer = thread::Builder::new()
            .name("guard-auto-close".to_owned())
            .spawn(move || {
                thread::sleep(Duration::from_secs(secs));
                let still_mine = {
                    let mut st = lock(&state);
                    let mine = st.door_epoch == epoch && st.door_open == Some(true);
                    if mine {
                        st.door_epoch = st.door_epoch.wrapping_add(1);
                    }
                    mine
                };
                if still_mine && let Err(err) = link.send(&ArduinoCommand::Close) {
                    eprintln!("[body-guard] auto-close failed: {err}");
                }
            });
    }

    fn status_json(&self) -> Value {
        let st = lock(&self.state).clone();
        json!({
            "link": self.link.describe(),
            "firmware": st.firmware,
            "door": match st.door_open { Some(true) => "open", Some(false) => "closed", None => "unknown" },
            "visitor_present": st.visitor_present,
            "visit_started_ms": st.visit_started_ms,
            "last_error": st.last_error,
            "auto_close_secs": self.cfg.auto_close_secs,
        })
    }

    fn done(params: &ActionExecuteParams, detail: String, units: u64) -> ActionExecuteResult {
        ActionExecuteResult {
            accepted: true,
            receipt: Some(make_terminal_receipt(
                params.action_id.clone(),
                params.capability_id.clone(),
                ReceiptOutcome::Done,
                None,
                Some(detail),
                Some(TerminationReason::Normal),
                Some(1.0),
                Some(units),
                params.h_act.clone(),
                Time::from_millis(now_ms()),
            )),
        }
    }

    fn failed(params: &ActionExecuteParams, code: &str, detail: String) -> ActionExecuteResult {
        ActionExecuteResult {
            accepted: true,
            receipt: Some(make_terminal_receipt(
                params.action_id.clone(),
                params.capability_id.clone(),
                ReceiptOutcome::Failed,
                Some(code.to_owned()),
                Some(detail),
                Some(TerminationReason::Normal),
                Some(0.0),
                Some(0),
                params.h_act.clone(),
                Time::from_millis(now_ms()),
            )),
        }
    }

    fn refused(params: &ActionExecuteParams, code: &str, detail: &str) -> ActionExecuteResult {
        ActionExecuteResult {
            accepted: false,
            receipt: Some(make_refused_receipt(
                params.action_id.clone(),
                params.capability_id.clone(),
                code,
                detail,
                params.h_act.clone(),
                Time::from_millis(now_ms()),
            )),
        }
    }

    fn run(&mut self, params: &ActionExecuteParams) -> ActionExecuteResult {
        match params.capability_id.as_str() {
            CAP_SPEAK => {
                let Some(text) = speak_text(params) else {
                    return Self::refused(
                        params,
                        "ERR_EMPTY_TEXT",
                        "chat.speak needs non-empty text",
                    );
                };
                match self.say(&text) {
                    Ok(()) => Self::done(
                        params,
                        "spoken to visitor".to_owned(),
                        text.chars().count() as u64,
                    ),
                    Err(err) => Self::failed(params, "tts_failed", err),
                }
            }
            CAP_DOOR_OPEN => {
                let p: DoorOpenPayload =
                    serde_json::from_value(payload_json(params)).unwrap_or_default();
                let secs = p.auto_close_secs.unwrap_or(self.cfg.auto_close_secs);
                if let Err(err) = self.link.send(&ArduinoCommand::Beep(self.cfg.open_beep_ms)) {
                    eprintln!("[body-guard] beep skipped: {err}");
                }
                match self.command_door(true) {
                    Ok(epoch) => {
                        self.schedule_auto_close(epoch, secs);
                        let detail = if secs > 0 {
                            format!("door open; closes automatically in {secs} s")
                        } else {
                            "door open".to_owned()
                        };
                        Self::done(params, detail, 1)
                    }
                    Err(err) => Self::failed(params, "door_unconfirmed", err),
                }
            }
            CAP_DOOR_CLOSE => match self.command_door(false) {
                Ok(_) => Self::done(params, "door closed".to_owned(), 1),
                Err(err) => Self::failed(params, "door_unconfirmed", err),
            },
            CAP_ALARM => {
                let p: AlarmPayload =
                    serde_json::from_value(payload_json(params)).unwrap_or_default();
                let ms = p.duration_ms.unwrap_or(3000).clamp(100, 30_000);
                match self.link.send(&ArduinoCommand::Alarm(ms)) {
                    Ok(()) => Self::done(params, format!("alarm for {ms} ms"), 1),
                    Err(err) => Self::failed(params, "link_down", err),
                }
            }
            CAP_LCD => {
                let p: LcdPayload =
                    serde_json::from_value(payload_json(params)).unwrap_or_default();
                let (l1, l2) = match (p.line1, p.line2, p.text) {
                    (Some(a), b, _) => (a, b.unwrap_or_default()),
                    (None, _, Some(t)) => wrap_lcd(&t),
                    (None, b, None) => (String::new(), b.unwrap_or_default()),
                };
                match self.link.send(&ArduinoCommand::Lcd(l1, l2)) {
                    Ok(()) => Self::done(params, "lcd updated".to_owned(), 1),
                    Err(err) => Self::failed(params, "link_down", err),
                }
            }
            CAP_STATUS => Self::done(params, self.status_json().to_string(), 1),
            CAP_APPROVAL_PROMPT => {
                let id = params.action_id.as_str();
                self.held
                    .insert(id.strip_prefix("approval-prompt:").unwrap_or(id).to_owned());
                let msg = "Mohon tunggu sebentar, saya sedang meminta persetujuan pemilik rumah.";
                if let Err(err) = self.say(msg) {
                    eprintln!("[body-guard] approval notice not spoken: {err}");
                }
                Self::done(
                    params,
                    "visitor told to wait for owner approval".to_owned(),
                    1,
                )
            }
            _ => Self::refused(params, "ERR_UNKNOWN_CAPABILITY", "unknown guard capability"),
        }
    }
}

impl BodyHandler for GuardBody {
    fn discover(&mut self, params: BodyDiscoverParams) -> Result<BodyDiscoverResult, Waist2Error> {
        Ok(BodyDiscoverResult {
            body_id: params.body_id.unwrap_or_else(|| self.body_id.clone()),
            protocol_version: CURRENT_PROTOCOL_VERSION,
            capabilities: self.descriptors(),
            places: vec![self.place.clone()],
        })
    }

    fn execute(&mut self, params: ActionExecuteParams) -> Result<ActionExecuteResult, Waist2Error> {
        if params.audience.is_empty() {
            return Err(Waist2Error::undeclared_audience());
        }
        let known = self
            .descriptors()
            .iter()
            .any(|d| d.id == params.capability_id);
        if !known {
            return Err(Waist2Error::unknown_capability(&params.capability_id));
        }
        if params.places.is_empty() || params.places.iter().any(|p| p != &self.place) {
            return Ok(Self::refused(
                &params,
                "ERR_UNKNOWN_PLACE",
                "action targets a place not owned by body-guard",
            ));
        }
        // Waist-2 approval probe: an `h_act`-bound "hold" payload parks the action as Held
        // until `approval/resolve` settles it.
        if params.h_act.is_some() && params.payload.as_bytes() == b"hold" {
            self.held.insert(params.action_id.as_str().to_owned());
            return Ok(ActionExecuteResult {
                accepted: true,
                receipt: Some(make_terminal_receipt(
                    params.action_id,
                    params.capability_id,
                    ReceiptOutcome::Held,
                    Some("PendingApproval".to_owned()),
                    Some("awaiting owner approval".to_owned()),
                    Some(TerminationReason::Normal),
                    Some(0.0),
                    Some(0),
                    params.h_act,
                    Time::from_millis(now_ms()),
                )),
            });
        }
        Ok(self.run(&params))
    }

    fn cancel(&mut self, params: ActionCancelParams) -> Result<ActionCancelResult, Waist2Error> {
        // Guard actions are short and already settled; report the cancel without side effects.
        let receipt: Receipt = make_terminal_receipt(
            params.action_id,
            CapabilityId::new(CAP_SPEAK),
            ReceiptOutcome::Failed,
            Some("canceled_by_core".to_owned()),
            params.reason,
            Some(TerminationReason::CanceledByCore),
            Some(0.0),
            Some(0),
            None,
            Time::from_millis(now_ms()),
        );
        Ok(ActionCancelResult {
            cancelled: true,
            receipt: Some(receipt),
        })
    }

    fn resolve_approval(
        &mut self,
        params: ApprovalResolveParams,
    ) -> Result<ApprovalResolveResult, Waist2Error> {
        Ok(ApprovalResolveResult {
            applied: self.held.remove(params.action_id.as_str()),
        })
    }

    fn on_percept(&mut self, params: PerceptEmitParams) -> Result<PerceptEmitResult, Waist2Error> {
        if params.audience.as_ref().is_none_or(Audience::is_empty) {
            return Err(Waist2Error::undeclared_audience());
        }
        if params.place != self.place {
            return Err(Waist2Error::invalid_receipt_transition(format!(
                "percept place '{}' is not owned by body-guard",
                params.place
            )));
        }
        Ok(PerceptEmitResult { accepted: true })
    }
}
