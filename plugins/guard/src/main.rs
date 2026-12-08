//! `body-guard` binary: Waist-2 NDJSON over stdio + Arduino serial pump + visitor console.
//!
//! Usage:
//!   body-guard [--serial /dev/ttyACM0|sim] [--baud 9600] [--body-id body-guard] [--offline]
//!   body-guard status --json

#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::env;
use std::io::{self, BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use body_guard::{
    ArduinoEvent, ArduinoLink, EventPump, GuardBody, GuardConfig, GuardShared, PerceptFactory,
    SerialLink, SharedState, SimLink, SpeechMirror, build_speaker, now_ms,
};
use monoagens_body_kit::{PersistentBodyRuntime, load_state_dir_from_env};
use monoagens_body_sdk::{
    BodyId, InboundFrame, OutboundBuilder, PerceptEmitParams, RpcId, Waist2Method, Waist2Request,
    Waist2Response, parse_inbound_line,
};
use serde_json::Value;

const RPC_TIMEOUT: Duration = Duration::from_secs(30);

struct Args {
    serial: String,
    baud: u32,
    body_id: String,
    offline: bool,
}

fn parse_args(raw: &[String]) -> Result<Args, String> {
    let mut args = Args {
        serial: "/dev/ttyACM0".to_owned(),
        baud: 9600,
        body_id: body_guard::DEFAULT_BODY_ID.to_owned(),
        offline: false,
    };
    let mut it = raw.iter();
    while let Some(a) = it.next() {
        let mut value = |name: &str| {
            it.next()
                .cloned()
                .ok_or_else(|| format!("{name} needs a value"))
        };
        match a.as_str() {
            "--serial" => args.serial = value("--serial")?,
            "--baud" => {
                args.baud = value("--baud")?
                    .parse()
                    .map_err(|e| format!("--baud: {e}"))?;
            }
            "--body-id" => args.body_id = value("--body-id")?,
            "--offline" => args.offline = true,
            "-h" | "--help" => {
                println!(
                    "body-guard [--serial /dev/ttyACM0|sim] [--baud 9600] [--body-id ID] [--offline]\n\
                     body-guard status --json"
                );
                std::process::exit(0);
            }
            other => return Err(format!("unknown argument '{other}'")),
        }
    }
    Ok(args)
}

type PendingMap = Arc<Mutex<HashMap<RpcId, Sender<Waist2Response<Value>>>>>;

/// Body-initiated JSON-RPC calls (percept/emit) multiplexed over the shared stdout.
#[derive(Clone)]
struct RpcBridge {
    stdout: Sender<String>,
    pending: PendingMap,
    builder: Arc<Mutex<OutboundBuilder>>,
}

impl RpcBridge {
    fn emit_percept(&self, params: PerceptEmitParams) -> Result<(), String> {
        let req = {
            let mut b = self.builder.lock().map_err(|_| "builder lock".to_owned())?;
            Waist2Request::new(Some(b.next_rpc_id()), Waist2Method::PerceptEmit, params)
        };
        let id = req.id.clone().ok_or("request without id")?;
        let wire = serde_json::to_string(&req).map_err(|e| format!("encode: {e}"))?;
        let (tx, rx) = mpsc::channel();
        self.pending
            .lock()
            .map_err(|_| "pending lock".to_owned())?
            .insert(id.clone(), tx);
        if self.stdout.send(wire).is_err() {
            return Err("stdout closed".to_owned());
        }
        let resp = rx.recv_timeout(RPC_TIMEOUT).map_err(|_| {
            if let Ok(mut p) = self.pending.lock() {
                p.remove(&id);
            }
            "gateway did not answer percept/emit".to_owned()
        })?;
        match resp.error {
            Some(err) => Err(format!("gateway error [{}]: {}", err.code, err.message)),
            None => Ok(()),
        }
    }
}

/// Visitor console clients (`nc 127.0.0.1 7878`); everything spoken is mirrored to them.
#[derive(Clone, Default)]
struct ConsoleHub {
    clients: Arc<Mutex<Vec<TcpStream>>>,
}

impl ConsoleHub {
    fn broadcast(&self, line: &str) {
        if let Ok(mut clients) = self.clients.lock() {
            clients.retain_mut(|c| writeln!(c, "{line}").is_ok());
        }
    }
}

impl SpeechMirror for ConsoleHub {
    fn mirror(&self, text: &str) {
        self.broadcast(&format!("🔊 {text}"));
    }
}

fn run_console(
    port: u16,
    hub: ConsoleHub,
    events: Sender<ArduinoEvent>,
    factory: PerceptFactory,
    bridge: RpcBridge,
    state: SharedState,
) {
    let listener = match TcpListener::bind(("127.0.0.1", port)) {
        Ok(l) => l,
        Err(err) => {
            eprintln!("[body-guard] visitor console disabled (port {port}: {err})");
            return;
        }
    };
    eprintln!("[body-guard] visitor console on 127.0.0.1:{port}");
    for stream in listener.incoming().flatten() {
        let Ok(reader_stream) = stream.try_clone() else {
            continue;
        };
        if let Ok(mut c) = hub.clients.lock() {
            let mut s = stream;
            let _ = writeln!(
                s,
                "AI Guard — konsol tamu. Ketik ucapan tamu, atau /datang [cm], /pergi, /status"
            );
            c.push(s);
        }
        let (events, factory, bridge, state, hub) = (
            events.clone(),
            factory.clone(),
            bridge.clone(),
            Arc::clone(&state),
            hub.clone(),
        );
        let _client = thread::Builder::new()
            .name("guard-console".to_owned())
            .spawn(move || {
                for line in BufReader::new(reader_stream).lines() {
                    let Ok(line) = line else { break };
                    let line = line.trim();
                    if line.is_empty() {
                        continue;
                    }
                    if let Some(rest) = line.strip_prefix("/datang") {
                        let distance_cm = rest.trim().parse::<u32>().ok();
                        let _ = events.send(ArduinoEvent::VisitorArrived { distance_cm });
                    } else if line == "/pergi" {
                        let _ = events.send(ArduinoEvent::VisitorLeft);
                    } else if line == "/status" {
                        let st = state.lock().map(|s| format!("{s:?}")).unwrap_or_default();
                        hub.broadcast(&st);
                    } else if let Err(err) =
                        bridge.emit_percept(factory.visitor_said(line, now_ms()))
                    {
                        hub.broadcast(&format!("(gagal kirim ke agent: {err})"));
                    }
                }
            });
    }
}

fn load_config() -> GuardConfig {
    GuardConfig::load_or_init_from_env().unwrap_or_else(|err| {
        eprintln!("[body-guard] config warning: {err}");
        GuardConfig::default()
    })
}

fn run_offline(args: &Args) -> io::Result<()> {
    let cfg = load_config();
    let (tx, _rx) = mpsc::channel();
    let link: Arc<dyn ArduinoLink> = SimLink::new(tx);
    let state: SharedState = Arc::new(Mutex::new(GuardShared::default()));
    let mut body = GuardBody::new(cfg, link, Box::new(body_guard::LogSpeaker), state)
        .with_body_id(BodyId::new(args.body_id.clone()))
        .with_ack_timeout(Duration::from_millis(1));
    let mut runtime = PersistentBodyRuntime::new(load_state_dir_from_env());
    runtime.run_stdio(io::stdin().lock(), io::stdout().lock(), &mut body)
}

fn run_live(args: &Args) -> Result<(), String> {
    let cfg = load_config();
    let (ev_tx, ev_rx): (Sender<ArduinoEvent>, Receiver<ArduinoEvent>) = mpsc::channel();
    let link: Arc<dyn ArduinoLink> = if args.serial == "sim" {
        SimLink::new(ev_tx.clone())
    } else {
        SerialLink::spawn(args.serial.clone(), args.baud, ev_tx.clone())
    };
    let state: SharedState = Arc::new(Mutex::new(GuardShared::default()));
    let speaker = build_speaker(&cfg)?;
    let hub = ConsoleHub::default();

    let (out_tx, out_rx) = mpsc::channel::<String>();
    let pending: PendingMap = Arc::new(Mutex::new(HashMap::new()));
    let bridge = RpcBridge {
        stdout: out_tx.clone(),
        pending: Arc::clone(&pending),
        builder: Arc::new(Mutex::new(OutboundBuilder::new("guard"))),
    };

    // stdout writer: the only thread touching stdout (NDJSON frames only).
    let writer = thread::spawn(move || {
        let stdout = io::stdout();
        let mut out = stdout.lock();
        for line in out_rx {
            if writeln!(out, "{line}").and_then(|()| out.flush()).is_err() {
                break;
            }
        }
    });

    // Event pump: Arduino events -> state + percepts.
    let mut pump = EventPump::new(cfg.clone(), Arc::clone(&link), Arc::clone(&state));
    let factory = pump.factory().clone();
    let pump_bridge = bridge.clone();
    let _pump = thread::Builder::new()
        .name("guard-pump".to_owned())
        .spawn(move || {
            for ev in ev_rx {
                for percept in pump.handle(ev, now_ms()) {
                    if let Err(err) = pump_bridge.emit_percept(percept) {
                        eprintln!("[body-guard] percept/emit failed: {err}");
                    }
                }
            }
        })
        .map_err(|e| format!("spawn pump: {e}"))?;

    if cfg.console_port != 0 {
        let (hub_c, ev_c, br_c, st_c) = (
            hub.clone(),
            ev_tx.clone(),
            bridge.clone(),
            Arc::clone(&state),
        );
        let port = cfg.console_port;
        let _console = thread::Builder::new()
            .name("guard-console-listen".to_owned())
            .spawn(move || run_console(port, hub_c, ev_c, factory, br_c, st_c));
    }

    // Gateway requests are executed on their own thread so slow TTS never blocks stdin reads.
    let (req_tx, req_rx) = mpsc::channel::<String>();
    let mut body = GuardBody::new(cfg, link, speaker, state)
        .with_body_id(BodyId::new(args.body_id.clone()))
        .with_mirror(Box::new(hub));
    let dispatch_out = out_tx.clone();
    let dispatcher = thread::spawn(move || {
        let mut runtime = PersistentBodyRuntime::new(load_state_dir_from_env());
        for line in req_rx {
            if let Some(reply) = runtime.dispatch_line(&line, &mut body)
                && dispatch_out.send(reply).is_err()
            {
                break;
            }
        }
    });

    for line in io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        match parse_inbound_line(trimmed) {
            Ok(InboundFrame::Response(resp)) => {
                let waiter = resp
                    .id
                    .as_ref()
                    .and_then(|id| pending.lock().ok().and_then(|mut p| p.remove(id)));
                if let Some(tx) = waiter {
                    let _ = tx.send(resp);
                }
            }
            Ok(InboundFrame::Request(_)) | Err(_) => {
                if req_tx.send(trimmed.to_owned()).is_err() {
                    break;
                }
            }
        }
    }
    drop(req_tx);
    let _ = dispatcher.join();
    // Pump/console threads keep stdout senders alive; give the writer a moment to drain the
    // final replies, then exit (detached threads end with the process).
    drop(out_tx);
    drop(bridge);
    thread::sleep(Duration::from_millis(200));
    drop(writer);
    Ok(())
}

fn main() {
    let raw: Vec<String> = env::args().skip(1).collect();
    if raw.first().is_some_and(|a| a == "status") {
        println!(
            "{}",
            serde_json::json!({ "ready": true, "needs": [], "detail": "body-guard ready" })
        );
        return;
    }
    let args = match parse_args(&raw) {
        Ok(a) => a,
        Err(err) => {
            eprintln!("body-guard: {err}");
            std::process::exit(2);
        }
    };
    let res = if args.offline {
        run_offline(&args).map_err(|e| format!("stdio error: {e}"))
    } else {
        run_live(&args)
    };
    if let Err(err) = res {
        eprintln!("body-guard: {err}");
        std::process::exit(1);
    }
}
