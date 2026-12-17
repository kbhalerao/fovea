# Fovea

A GPU-accelerated spatial attention cockpit for live `herdr` agent fleets, built with **GPUI (`0.3.0`)** — Zed's hybrid immediate/retained-mode UI framework for Rust. Features a 3D cylindrical carousel over receding topographic contours, a hardware-rendered `vt100` Fovea stage (single focus or up to 4 equal pinned panes), a local Chrome tab bridge, and standalone GPUI examples.

> **Toolchain & Prerequisites:**
> - `rust-toolchain.toml` pins Rust `1.100.0` (matching upstream `zed-industries/gpui`, required by `gpui-macros 0.3.0`).
> - Runtime expects `herdr-core` (`hc` CLI in `PATH`) for live session discovery (`hc ls`) and framed PTY streaming (`hc connect`).

## Quickstart

```sh
# Launch Fovea in release mode (recommended for 120fps+ GPU rendering)
cargo run --release

# Run unit tests
cargo test
```

## Keybindings (`Fovea` context)

| Shortcut | Action |
| --- | --- |
| `Alt+G` / `Ctrl+P` | Open Quick Go fuzzy switcher (sessions + Chrome tabs) |
| `Alt+I` | Pin / unpin focused card to the Fovea plane (up to 4 equal panes) |
| `Alt+1` .. `Alt+6` | Jump to related satellite session #1–#6 |
| `Alt+Shift+1` / `2` / `3` | Switch attention mode (`DeepFocus` / `Flow` / `PollStack`) |
| `Alt+N` / `Alt+→` | Dismiss current card and pull next incoming session |
| `Alt+P` / `Alt+←` | Recall last dismissed card |
| `Alt+F` / `Alt+Enter` | Toggle full-screen curtain behind Fovea |
| `Alt+O` | Toggle flat tiled desktop Overview morph |
| `Alt+T` | Toggle `TRM ❯` (`@session` / `/command` routing bar) |
| `Alt+B` | Focus best-matched Chrome tab for the current session |
| `Alt+A` | Toggle *Auto-bring* matched Chrome tab on focus |
| `Alt+C` | Show / hide Chrome tabs in carousel |
| `Alt+X` | Close focused Chrome tab |
| `Alt+-` / `Alt+=` | Shrink / expand Fovea panel size |
| `Alt+R` | Refresh `hc ls` fleet immediately |
| `Alt+W` | Simulate a waiting session (demo/testing) |
| `Alt+Esc` | Close overlay / exit Overview or Curtain / unfocus |

## Architecture (`src/`)

- `src/main.rs` — Window bootstrap and `Fovea` keybindings.
- `src/actions.rs` — GPUI action declarations (`actions!(fovea, [...])`).
- `src/app/` — `FoveaApp` state (`mod.rs`), fleet & carousel physics (`fleet.rs`), keyboard/TRM/Quick Go/selection input (`input.rs`), GPU scene & 3D carousel renderer (`render.rs`), and card/rail/overlay builders (`cards.rs`).
- `src/vt.rs` — Framed `hc connect` multiplex client, `vt100::Parser` snapshotting, Kitty keyboard + DEC `?2026` synchronized output tracking, and GPU canvas text painter.
- `src/carousel.rs` — 3D cylinder projection, quad hit-testing, equal multi-pane layout, and `rank_session()` scoring.
- `src/herdr.rs` — `hc ls` JSON schema and CLI poller.
- `src/chrome_bridge.rs` — Local HTTP bridge (`127.0.0.1:47821`) and tab-to-session matching.
- `src/slash.rs` — Built-in, global (`~/.claude/`), and project-local slash-command discovery & prompt completion.
- `src/state.rs` — Persisted UI preferences at `~/.config/fovea/state.json` (with automatic fallback from legacy `~/.config/horizon/state.json`).
- `src/fonts.rs` & `src/widgets.rs` — Installed monospace font probing/metrics and shared UI helpers.

## Chrome Tab Bridge (`chrome-bridge/`)

Fovea runs a local HTTP bridge on `127.0.0.1:47821`. To stream open Chrome tabs and focus/pop out related tabs directly from Fovea:

1. Open `chrome://extensions` in Google Chrome and enable **Developer mode**.
2. Click **Load unpacked** (or reload) and select `chrome-bridge/`.
3. Fovea matches tabs automatically by terminal URLs, workspace/repo name, or explicit `herdr` labels:
   ```sh
   hc label t17 ref_url=http://localhost:3000
   ```
   Click any matched tab pill (or press **`Alt+B`**) to focus it, click **`↗`** to pop it into its own window, or toggle **`Alt+A`** (*Auto-bring*) so pulling a session into Fovea brings its browser tab with it.

## Standalone GPUI Examples (`examples/`)

| Target | Command | What it demonstrates |
| --- | --- | --- |
| **Interactive Showcase** | `cargo run --example showcase` | Tabbed tour starting on **Tree View**, plus Layout, Counter, List, and Canvas |
| **Gravity Lens Prototype** | `cargo run --example gravity_lens` | Earlier 2D Foveated Gravity Lens over live `hc ls` / `hc read` sessions |
| **Virtualized Tree View** | `cargo run --example tree_view` | Zed-style flattened tree in `uniform_list`, keyboard nav, node inspector, 5k-node stress toggle |
| **Recursive `div()` Tree** | `cargo run --example nested_tree` | Simple recursive `render_node()` with CSS indent borders |
| **Hello World** | `cargo run --example hello_world` | Minimal window, centered text, and styled colored swatches |
| **Counter + Keys** | `cargo run --example counter` | State mutation, `cx.notify()`, `FocusHandle`, `actions!`, and `KeyBinding` |
| **Grid Layout** | `cargo run --example grid_layout` | Responsive Holy Grail layout using `grid()` and `container_query()` |
| **Uniform List** | `cargo run --example uniform_list` | Virtualized scrolling over 1,000 rows (`uniform_list`) |
| **Custom Painting** | `cargo run --example painting` | `canvas()`, `PathBuilder` fills/gradients, and freehand mouse drawing |

## Linux / Ubuntu System Dependencies

On Ubuntu/Debian, GPUI links against Wayland, X11, XKB, Fontconfig, and Vulkan development libraries:

```sh
sudo apt update
sudo apt install build-essential pkg-config libfontconfig-dev \
  libwayland-dev libxkbcommon-dev libxcb1-dev libxkbcommon-x11-dev libvulkan1
```

## Further Reading

- Official GPUI Docs: https://gpui.rs/docs/
- Official GPUI Repository & Full 45+ Examples: https://github.com/zed-industries/gpui
