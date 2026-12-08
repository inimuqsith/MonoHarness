## ADDED Requirements

### Requirement: Plugin-Only Door Guard Body
The system SHALL provide a Waist-2 adapter body `body-guard` that owns the place `guard:door` and drives an Arduino UNO door guard without any change to core, gateway, valve, or protocol crates.

#### Scenario: Visitor arrival wakes the agent
- **WHEN** the firmware reports `MOTION 1 <cm>` and no visit is active or within `arrival_cooldown_secs`
- **THEN** `body-guard` emits one `percept/emit` on `guard:door` addressed to `soul`, with audience `{visitor_account, soul, owner_actors...}` and Indonesian guidance that names the owner DM places.

#### Scenario: Speech reaches the visitor
- **WHEN** the gateway executes `chat.speak` on `guard:door`
- **THEN** the text is spoken through the configured TTS backend, shown on the LCD (two 16-column lines), mirrored to the visitor console, and a `done` receipt is returned.

#### Scenario: Door opens only on confirmed hardware state and relocks
- **WHEN** `guard.door_open` executes
- **THEN** the body beeps, sends `OPEN`, returns `done` only after the firmware reports `DOOR OPEN` (otherwise `failed`), and sends `CLOSE` after `auto_close_secs` unless a newer open or close command superseded it.

#### Scenario: Foreign places are refused
- **WHEN** an action or percept targets a place other than `guard:door`
- **THEN** the action is `refused` with `ERR_UNKNOWN_PLACE` and the percept is rejected.

#### Scenario: Waist-2 conformance
- **WHEN** `monoagens-conformance body --level should` runs against `body-guard --offline` or `body-guard --serial sim`
- **THEN** all 10 checks (`B-MUST-01..07`, `B-SHOULD-01..03`) pass.
