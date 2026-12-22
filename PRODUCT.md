# LLMEM

<!-- impeccable:product-schema 1 -->

## Platform

Native desktop on Windows and Linux. The Rust desktop app uses egui through eframe. The engine's web interface is a separate destination.

## Users

People who run local language models daily and want fast controls without losing access to technical detail. They often keep the app open next to a client or editor.

## Product Purpose

From an ordinary resizable window, a user should be able to identify the model serving requests and copy the local API base URL in five seconds when a model is ready. The visible state must also make it clear when nothing is ready.

## Positioning

LLMEM manages local inference engines, model packs and server lifecycle. LLMEM is the desktop app's name. Basalt is the engine, not the name of the app. Do not imply support for engines that cannot be managed.

## Capabilities and Constraints

The desktop app and `bman` share configuration. Preserve the CLI, executable names, configuration keys, paths and existing workflows. The scope is all current desktop screens, including first run, plus corrections to misleading behavior. A new engine integration is not part of this redesign.

## Product Principles

- Report the live model first. Keep the selected pack distinct from what the server actually reports.
- Make the local API base URL including `/v1` easy to copy. Network addresses have their own copy actions; the browser URL is not the API URL.
- A healthy server started elsewhere can be ready. Show `Ready · External`, allow copying and withhold process controls.
- Give frequent actions priority and keep details accessible in a narrow window.

## Evidence on Hand

The original [dashboard](docs/screenshot-dashboard.png) and [model browser](docs/screenshot-models.png) illustrate the previous UI, not the redesigned product. See `src/gui.rs` for desktop actions and `src/server.rs` for the distinction between health and process state.
