# Fovea

![Fovea pulling the next session, pinning two, the overview and Quick Go, with terminal text redacted](docs/demo.gif)

Fovea is a desktop cockpit for a fleet of terminal coding agents that run in [herdr](https://github.com/ogulcancelik/herdr). It puts the session that needs you in the center, queues the rest on a ring around it, and holds back the ones that can wait while you are in flow.

Use it when you run more agent sessions than you can watch. herdr keeps the sessions alive and knows which ones are blocked, working or done. Fovea decides which one you see next and gives you a live terminal for it.

Fovea is written in Rust with [GPUI](https://github.com/zed-industries/zed/tree/main/crates/gpui), the UI framework of the Zed editor. It runs on Linux (Wayland and X11). Other platforms are not tested.

## Requirements

- herdr, with its `hc` CLI in `PATH`. Fovea reads the fleet with `hc ls` and `hc get`, and streams each terminal with `hc connect`.
- The Rust toolchain that `rust-toolchain.toml` pins. `rustup` installs it on the first build.
- On Ubuntu or Debian, the GPUI system libraries:

  ```sh
  sudo apt install build-essential pkg-config libfontconfig-dev \
    libwayland-dev libxkbcommon-dev libxcb1-dev libxkbcommon-x11-dev libvulkan1
  ```

## Run

```sh
cargo run --release
```

Fovea opens one window on the primary display and lists every live herdr terminal, on this machine and on the machines herdr connects to.

## How it decides what you see

- **The center** holds the focused session, or up to four pinned sessions side by side. Keys go to the focused terminal.
- **The left arc** is the queue: `Alt+N` pulls its first card into the center. Blocked sessions come first. Next come sessions untouched for 10 minutes or more, then sessions that ask you for a next step, then sessions that appear done.
- **The right arc** is your trail: `Alt+P` steps back to the card you left last, and `Alt+N` then returns. The queue never reorders the trail.
- **The flow score** rises with steady typing or dictation and halves every five minutes without input. Terminal output does not count. In Flow mode, a queued card lights up only when its urgency is above the score.

The full rules are in [`docs/decision-model.md`](docs/decision-model.md).

To tell an ask from a finished report, Fovea can send each stop message to a classifier. Set `FOVEA_DECIDE_URL` to an endpoint that takes the `decide` request in `src/attention.rs`. Without it, Fovea uses a keyword rule.

Fovea reads `KEY=value` lines from `~/.config/fovea/env` at startup, so settings such as `FOVEA_DECIDE_URL` need no shell profile. A variable set in the shell takes precedence.

The flow score writes counts, never text, to `~/.local/state/fovea/flow.jsonl`, so you can tune it against your own day.

## Keys

| Key | Action |
| --- | --- |
| `Alt+N` / `Alt+→` | Pull the next session from the queue |
| `Alt+P` / `Alt+←` | Step back to the session you left last |
| `Alt+G` | Find a session or Chrome tab by name |
| `Alt+I` / `Alt+Shift+I` | Pin or unpin the focused session; unpin all |
| `Alt+[` / `Alt+]` | Move between pinned sessions |
| `Alt+1` … `Alt+6` | Jump to a related session |
| `Alt+Shift+1` / `2` / `3` | Deep focus / Flow / Poll mode |
| `Alt+Shift+N` | New terminal in the focused session's folder and machine |
| `Alt+F` / `Alt+Enter` | Full-screen curtain behind the center |
| `Alt+O` | Overview of all sessions |
| `Alt+D` | Show or hide the left dock |
| `Alt+T` | Command bar (`@session` and `/command`) |
| `Alt+-` / `Alt+=` | Shrink or expand the center |
| `Alt+R` | Read the fleet again |
| `Alt+,` | Settings |
| `Alt+Esc` | Close an overlay or leave the current view |

In the terminal:

- `Ctrl+Shift+C`, `Ctrl+Insert`, or `Ctrl+C` with a selection copies. `Ctrl+V` or `Shift+Insert` pastes. An image on the clipboard is saved to a file, and Fovea pastes its path.
- Clicks and drags go to the program when it asks for the mouse, for example Claude Code in fullscreen mode. `Shift+drag` makes Fovea's own selection.
- `Ctrl+click` opens a link, including OSC 8 hyperlinks.

## Chrome tabs

Fovea can show your Chrome tabs next to the sessions they belong to.

1. Open `chrome://extensions` and turn on **Developer mode**.
2. Click **Load unpacked** and select `chrome-bridge/`.

The extension talks to Fovea on `127.0.0.1:47821` and nothing else. Fovea matches tabs to sessions by URLs on the terminal screen, by project name, and by the `ref_url` label. To link a tab to the focused session, `Alt+click` the tab in the dock, or set the label yourself:

```sh
hc label t17 ref_url=http://localhost:3000
```

`Alt+B` brings the best-matched tab forward. `Alt+A` brings it each time you focus the session. `Alt+C` shows or hides tabs on the ring.

## Layout

- `src/app/` — window state, the ring, input and rendering.
- `src/attention.rs` — the queue order and the stop-message classifier.
- `src/flow.rs` — the flow score and its log.
- `src/vt.rs` — the `hc connect` client, the terminal emulator state and key encoding.
- `src/herdr.rs` — the `hc` calls and their JSON.
- `src/chrome_bridge.rs` — the local tab bridge and tab matching.
- `examples/` — small GPUI programs written while learning the framework. `cargo run --example showcase` opens a tour.

## Credits

- [herdr](https://github.com/ogulcancelik/herdr) runs the sessions and tracks their state. Fovea is a view over it and would not exist without it.
- [GPUI](https://github.com/zed-industries/zed) from Zed Industries draws every frame on the GPU.
- [vt100](https://crates.io/crates/vt100) parses the terminal output.

## License

Apache-2.0. See [`LICENSE`](LICENSE).
