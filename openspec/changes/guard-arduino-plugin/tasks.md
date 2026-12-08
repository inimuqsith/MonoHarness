# Tasks

- [x] 1. Firmware `guard_uno.ino`: PIR debounce, servo, LEDs, buzzer, LCD, line protocol, `CFG`.
- [x] 2. `body-guard` crate: protocol parser, config (`plugins/guard.toml`), serial + simulator link.
- [x] 3. Event pump: arrival/speech/left percepts on `guard:door` with owner in audience, cooldown.
- [x] 4. Capabilities: `chat.speak`, `guard.door_open` (auto-close epoch), `guard.door_close`,
      `guard.alarm`, `guard.lcd`, `guard.status`, `approval.prompt`.
- [x] 5. TTS backends: Libra-TTS HTTP sidecar, command, log; visitor console mirror.
- [x] 6. Tests (unit + integration with simulator) and `monoagens-conformance body` MUST/SHOULD 10/10.
- [ ] 7. Live run with the paid model (DeepSeek via Palepale) and real hardware; record findings
      about cross-place owner messaging and Valve behavior.
