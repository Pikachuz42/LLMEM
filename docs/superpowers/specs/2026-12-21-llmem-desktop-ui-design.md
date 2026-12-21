# LLMEM desktop redesign: Live model

**Decision:** direction A. **Baseline:** `f1dace4`. **Scope:** native Windows and Linux desktop app. This is a design brief, not a report of implemented features.

## First proof

A daily user with LLMEM beside an editor can identify the model actually serving requests and copy the correct API base URL within five seconds of a ready view. No scrolling, opening another page or hunting through a list of addresses. Check the clipboard, not just the button label. Server start and model loading are separate from this usability measurement.

**Proposed half-screen test:** 640 × 560 logical pixels inside a 1280-wide desktop. The current 860-point minimum width must come down. Also check 1020 × 700, a larger window and increased text scale. Record the viewport, platform and scale. Report a timed user trial separately from visual and automated checks.

## Visual direction

Use a labeled blue sidebar, deep navy work area, comfortable system text, compact aligned rows for lists and monospace only for addresses, paths and log data. Keep the live name and textual readiness together, with the local API directly below. The copy action stays in the same place during polling and briefly acknowledges success. Fold navigation into a keyboard-accessible menu in narrow windows; stack the address and action if needed. Avoid a second status feed across the header.

Target dark colors from the chosen comparison: surface `#111b27`, sidebar `#162739`, primary text `#eff6ff`, secondary text `#b0c3d5`, action `#87befb` with `#0a2138` text, ready `#73dfbb`, warning `#ffd28c`, destructive `#ffa99a`. Use equivalent semantic colors for Light. Dark is the default; offer Light and System. Theme choice is a desktop preference, not an engine setting. Do not force a restart or rewrite engine configuration to change appearance.

The alternative service board aligned every value but pushed Copy API below four status rows. In the selected layout, the eye moves from the live name and readiness to a single address field with Copy API, then to secondary controls and GPU readings. Keep technical details behind a disclosure, with no repeated summary or decorative cards.

Carry this hierarchy across the window:

- **Models:** Put the tab switcher and search above the list. Keep file size, status and actions aligned. At narrow widths, move secondary facts below the name instead of shrinking text. Make the full filename accessible before any action. Separate removal from the primary action.
- **Engine:** Lead with the running version and the selected version for next start. Put available versions and installation actions below. Keep manual tags accessible without making them the first step.
- **Setup and Settings:** Pair each path with Browse. Group related fields, place corrections beside the field and keep the pending changes summary beside Save and Apply. Use a single column when narrow.
- **Logs:** Keep search, pause and return-to-live controls above a selectable, fixed-width text area. Give the text the remaining window. A global transfer strip must not cover the last line or another screen's actions.
- **Across screens:** Use a visibly distinct focus outline, readable labels and keyboard navigation. Target text contrast of at least 4.5:1 for body text and 3:1 for large text and focus indicators. In dialogs, contain focus, let Escape cancel before an action starts and return focus to the opener if it remains available.

## 1. Dashboard and navigation

| ID | Required behavior | Acceptance check |
| --- | --- | --- |
| D1 | Use LLMEM in the window title, navigation and first run. Basalt identifies the engine. Keep Dashboard, Engine, Models, Settings and Logs easy to reach. | Resize from full to narrow and back without losing destination, keyboard focus or unsaved edits. No path pushes an action off screen. |
| D2 | Show the model reported by live health beside Ready. Show the selected pack separately when it is not the serving pack. A model alias is not a filename. | With A running and B selected for next start, identify A as serving and B as next. Missing live identity is unknown, not B. Every visible status agrees. |
| D3 | Copy the live local API base including `/v1` in one action. Provide separate copy actions for available network API addresses. Keep Open web UI distinct. | Paste the result into a plain text target. Check a non-default port and separate web port. Do not invent a working loopback URL for a server bound only to another interface. Never copy a wildcard or the web page as an API address. |
| D4 | Separate readiness from ownership. A healthy, loaded server without a trusted local owner is **Ready · External**. Allow copy, never control that process. | Test with no tracked process, an untrusted stale record, and a healthy external endpoint. Start, stop, restart and indirect restarts through model, engine or settings actions cannot target it. |
| D5 | Distinguish checking, stopped, starting, loading, ready, unavailable and failed. Lead with the relevant next action. Keep Stop and Restart separate from Copy. | Provide elapsed loading time, real stage and percentage only when reported, plus a Logs link. A missing percentage is not 0%. A failed or stale poll cannot leave a false Ready badge. |
| D6 | Display VRAM used/total, utilization, temperature and power once in a compact row. Let it wrap. | Missing GPU data does not imply zero usage or hide the live model. Polling does not reset navigation, focus or selection. |

## 2. Models and Engine

| ID | Required behavior | Acceptance check |
| --- | --- | --- |
| M1 | Models opens on Installed. Discover searches the existing catalog. Group variants by model and align format, size, installed state and actions. Preserve exact filenames. | Compare long and short names. Actions remain reachable. Show empty, loading, no matches, error and retry states. Unknown size or format is not a fabricated value. |
| M2 | Show file size and free space on the destination filesystem before download. Explain insufficient space. | A known shortage blocks a new transfer. An existing matching-size file can still be verified. Unknown free space is not a pass or a VRAM compatibility claim. |
| M3 | A persistent job strip follows navigation. Show filename, bytes, measured speed when available, verification stage and final result. | Navigate during transfer. A checksum mismatch fails visibly, a missing source checksum is not called verified, and a completed transfer is not necessarily a verified install. No pause/resume or queue is implied. |
| M4 | Switching a running model names the interruption and offers Cancel, Use on next start, or Switch and restart. An idle selection does not start a server. | Cancel changes nothing. Deferring B leaves A serving. After a completed switch, saving an unrelated field never restores the previous selection. |
| M5 | If B fails after A stops, report the actual state and offer an explicit Restore A when the prior configuration is known. | No silent retry. Verify a successful restore with live health. A restore failure remains visible with Logs, never false success. If B is still starting, resolve ownership and state before launching another process. |
| M6 | Protect in-use and selected packs. Confirm removal of an inactive file with exact filename, path and size. Focus Cancel by default. | Escape, Cancel and the default action leave the file intact. Recheck the target at confirmation and refuse changed or unsafe targets. With A serving and B queued, protect both. Use only temporary files in tests. |
| E1 | Distinguish running, selected, installed and latest available Basalt versions. Preserve manual version installation. Ask before interruption. | Checking or declining never restarts a server. A deferred change remains visibly pending. A failed check is not up to date. Show which version actually runs after a failure. |

## 3. Setup, Settings and Logs

| ID | Required behavior | Acceptance check |
| --- | --- | --- |
| S1 | Suggest OS-appropriate folders and port. Allow browsing and reuse of existing installations. Show the next missing step. | Fresh, partial and already populated directories are handled without overwriting user files. Explain invalid paths and ports inline. Never replace an unreadable config with defaults. |
| S2 | Identify changed fields and those requiring a restart. Separate Save for later from Apply with restart. | Saving a new port does not relabel the running endpoint as the new one. Show pending changes. No unexpected start or restart. Reload reads the current file and protects unsaved edits. Preserve unrelated config keys and explicit config paths. |
| S3 | Search the server log, pause following, select and copy lines, then jump back to live output. | While paused, new lines cannot move the selection or replace what is being read. Search handles no matches. Returning to live resumes following. Errors link to relevant diagnostics. |

## What the window can claim

- **Live:** Use the latest successful health response from the current endpoint, never a previous endpoint or a saved choice. While the server is running, pending settings must not redirect polling or Copy API. If identity is unavailable, say so. If readiness is unknown, do not offer a ready endpoint. If copying fails, leave the URL selectable.
- **Managed:** Only enable process changes when the recorded launch and live process match. A PID alone is not proof. Recheck ownership before acting. If a reported model cannot be tied to an exact file, do not guess which pack can be safely removed.
- **Next start:** A saved change is not live until observed. A successful launch request is not proof that the model has loaded. Preserve the previous working selection for an explicit restore, report failures without starting a second process, and leave unrelated changes intact.

## Offline example for acceptance testing

Use a disposable fixture, not a user's server: a managed server on port 8123 reports `loaded: true, model: alpha`. Its separate web page uses 8125. Select `beta.basalt` for next start and save a future API port of 8124. Expect **alpha · Ready**, `http://127.0.0.1:8123/v1` on the clipboard, and beta plus 8124 marked pending. Remove just the trusted ownership evidence in a separate fixture: the visible model and URL stay the same; ownership becomes external and process actions are unavailable. This is an expected result, not a measured run.

## Code evidence and scope limits

- [Desktop state and controls](../../../src/gui.rs): at the baseline, compare `state_badge` with `draw_dashboard`; compare `Action::UsePack` and `Msg::Done` with `sync_settings`. These paths can contradict one another. A successful background write must update the UI's source of saved state without overwriting unrelated drafts.
- [Server state](../../../src/server.rs): distinguish `process_alive`, `health`, `loaded` and recorded launch details. Do not infer pack identity solely from an alias. [Model removal](../../../src/models.rs) accepts `assume_yes`; the GUI currently passes true. Preserve the lower-level path and active-file safeguards.
- Keep Rust, egui/eframe, existing worker threads and the `bman` contract. Retain `basalt-manager`, stored paths, environment overrides, CLI arguments, exit codes and JSON behavior. No new engine, web rewrite, telemetry, network exposure change or cloud service. Get approval for new dependencies or compatibility changes. No publication, deployment, live model operations or user-file deletion.
- Use idiomatic existing Rust patterns such as `actions.push(Action::Start);` to keep paint code separate from effects. Reuse existing modules; introduce a helper only for a demonstrated shared rule. Keep blocking work off the UI thread. Support keyboard access, visible focus, meaningful text alongside color and readable contrast across themes.

## Evidence required before calling the redesign complete

Run `cargo fmt --check`, `cargo clippy --locked --all-targets -- -D warnings`, `cargo test --locked` and `cargo build --locked --release`. Record the original baseline separately. Add failing regression checks before fixes for the state, switch and file safety cases. Run existing [CLI integration tests](../../../tests/cli.rs) unchanged as a compatibility gate. Capture native windows, including ready, external, loading, failed switch, the model table, settings and paused logs. Cover Windows and Linux; explicitly list anything not exercised. The HTML mockup is a direction reference, never proof of native behavior.
