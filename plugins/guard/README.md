# body-guard: AI Guard (Arduino UNO)

`body-guard` is a door guard built **only as a plugin**. It makes no changes to core, gateway,
valve, or protocol. It is a Waist-2 adapter body that owns the place `guard:door`.

```
PIR sees someone ──► percept "[SENSOR PINTU] ..." ──► agent (DeepSeek) ──► chat.speak ──► TTS + LCD
visitor answers  ──► percept "[TAMU DI PINTU] ..." ─┘          │
                                                                ├──► chat.speak to tg:dm/wa:dm (asks the owner)
owner replies on Telegram/WhatsApp ───────────────► agent ──────┴──► guard.door_open ──► servo + green LED + buzzer
                                                                         (auto-close ──► red LED)
```

## Hardware (matches the diagram)

| Component | Arduino UNO pin |
|---|---|
| PIR HC-SR501 | VCC 5V, GND, OUT → **D2** |
| Servo SG90 | VCC 5V, GND, signal → **D9** |
| LCD 16x2 + I2C | VCC 5V, GND, SDA → **A4**, SCL → **A5** (address 0x27; try 0x3F if the screen stays blank) |
| Green LED | **D6** → 220 Ω → LED → GND |
| Red LED | **D7** → 220 Ω → LED → GND |
| Buzzer | (+) → **D8**, (−) → GND |
| *(optional)* HC-SR04 | TRIG → **D4**, ECHO → **D5** |

> **About "30 cm":** a PIR only detects motion. It cannot measure distance. Its range (about 3–7 m)
> is set with the Sx potentiometer. For a real 30 cm gate, add an HC-SR04 and set
> `USE_ULTRASONIC 1` in the firmware. The `max_cm` setting then applies.

Firmware: `firmware/guard_uno/guard_uno.ino`. In the Arduino IDE, install the library
**LiquidCrystal_I2C** (Frank de Brabander), then upload.

### Sensor timing (set in `plugins/guard.toml` and pushed to the firmware at boot)

| Key | Default | Meaning |
|---|---|---|
| `sample_ms` | 200 | Read the sensor every 200 ms |
| `confirm_ms` | 2000 | Motion must last 2 s before it counts as a visitor (filters out passers-by and cats) |
| `clear_ms` | 8000 | No motion for 8 s means the visitor left |
| `arrival_cooldown_secs` | 20 | Ignore a new arrival within 20 s of the previous one |
| `auto_close_secs` | 10 | The door closes by itself after opening |

## Serial protocol (9600 baud, one line per message)

- Arduino → laptop: `HELLO`, `MOTION 1 <cm>`, `MOTION 0`, `DOOR OPEN`, `DOOR CLOSED`, `OK <cmd>`, `ERR <msg>`
- Laptop → Arduino: `OPEN`, `CLOSE`, `BEEP <ms>`, `ALARM <ms>`, `LCD <line1>|<line2>`, `CFG <key> <value>`, `STATUS`, `PING`

## Running

```bash
cargo build --release -p body-guard
```

`monoagens.toml`:

```toml
[plugins.guard]
kind = "adapter"
command = "/path/to/MonoHarness/target/release/body-guard"
args = ["--serial", "/dev/ttyACM0"]   # or ["--serial", "sim"] without hardware

# The person at the door may chat, but never open the door (RBAC member = chat.* only).
[[person]]
actor_id = "per_door_visitor"
roles = ["member"]
accounts = [{ body_id = "body-guard", account_id = "guard:visitor" }]
```

`plugins/guard.toml` is created on first run. Fill in at least:

```toml
owner_actors = ["per_owner"]                  # owner's [[person]].actor_id
owner_places = ["tg:dm:<chat_id>"]            # where the agent asks the owner
tts_backend  = "http"                         # Libra-TTS sidecar
```

**WSL2:** attach the UNO from Windows PowerShell (admin) with
`usbipd bind --busid <id>` and then `usbipd attach --wsl --busid <id>`. The board then appears as `/dev/ttyACM0`.

### Indonesian voice (Libra-TTS)

```bash
python3 -m venv .venv-tts && . .venv-tts/bin/activate
pip install "libra-tts[onnx] @ https://github.com/ekambrar100/Libra-TTS/archive/refs/heads/main.zip"
python3 plugins/guard/tools/libra_tts_server.py --port 18090          # --dry-run without the model
```

If you do not have Libra-TTS, use `tts_backend = "command"` with `tts_command = ["espeak-ng","-v","id","{text}"]`.

### Visitor console (testing / no STT)

```bash
nc 127.0.0.1 7878
/datang 25          # simulate the PIR: a visitor at 25 cm
Saya Budi, mau antar paket
/pergi              # the visitor leaves
```

Everything the agent says is also shown on the console as `🔊 ...`.

## Tests

```bash
cargo test -p body-guard
./target/debug/monoagens-conformance body --target ./target/debug/body-guard --target-arg --offline --level should
```
