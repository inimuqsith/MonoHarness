# Proposal: `guard-arduino-plugin`

## Why

We want to test how far a **plugin alone** can take MonoHarness into the physical world, with
zero changes to core, gateway, valve, or protocol crates. The test case is an "AI Guard" for a
house door built from an Arduino UNO, a PIR HC-SR501, an SG90 servo, green/red LEDs, a buzzer,
and an I2C 16x2 LCD: the agent greets a visitor by voice (Indonesian TTS), asks their name,
checks with the owner over Telegram/WhatsApp, and opens the door only if the owner agrees.

## What Changes

- New Waist-2 adapter body `plugins/guard` (binary `body-guard`), a workspace member that
  depends only on `monoagens-body-kit` and `monoagens-body-sdk`.
- Owns one place, `guard:door`. Sensor events and visitor speech become `percept/emit` there.
  The audience is the visitor account, `soul`, and the configured owner actors.
- Capabilities: `chat.speak` (TTS + LCD), `guard.door_open` (servo, green LED, buzzer, auto-close),
  `guard.door_close` (red LED), `guard.alarm`, `guard.lcd`, `guard.status`, `approval.prompt`.
- Arduino firmware `plugins/guard/firmware/guard_uno` with a line protocol over USB serial.
  It debounces the PIR (sample, confirm, and clear windows set from the host) and supports an
  optional HC-SR04 for a real 30 cm gate.
- Built-in Arduino simulator (`--serial sim`) and a local visitor console (`nc 127.0.0.1 7878`)
  for tests and demos without hardware or STT.
- Libra-TTS sidecar `plugins/guard/tools/libra_tts_server.py` (loads the model once and plays
  audio). Also supports a `command` backend (e.g. espeak-ng) and a `log` backend.

## Impact

- No changes to `crates/*`. Adds one workspace member and the `serialport` dependency
  (`default-features = false`, no libudev).
- Who may open the door is enforced by existing RBAC: bind the visitor account to a `member`
  `[[person]]` (chat only); the owner role keeps `*`.
