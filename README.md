# Fovea

A GPU-accelerated spatial attention cockpit for live `herdr` agent fleets, built with **GPUI (`0.3.0`)** — Zed's hybrid immediate/retained-mode UI framework for Rust. Features the Horizon 3D cylindrical carousel, the Fovea gravity lens, a Chrome tab bridge, and standalone GPUI examples.

> **Toolchain note:** `rust-toolchain.toml` pins Rust `1.100.0` (matching upstream `zed-industries/gpui`), which `gpui-macros 0.3.0` requires.

## Core GPUI Mental Model

1. **Application (`gpui_platform::application()`)** — Boots the OS event loop (Wayland/X11 on Linux, Metal on macOS, DirectX on Windows) and gives your startup closure an `&mut App`.
2. **Entities (`Entity<T>`)** — Views and models are plain Rust structs owned by GPUI's entity store (`cx.new(|_| MyView { ... })`), giving you safe handle-based state without `Rc<RefCell<...>>`.
3. **Declarative Views (`Render` + `div()`)** — A view implements `Render` and returns a tree of Flexbox/Grid `div()` elements styled via Tailwind-like method chains (`.flex()`, `.gap_3()`, `.bg(...)`, `.hover(...)`).
4. **Explicit Re-rendering (`Context<Self>` + `cx.notify()`)** — There is no Virtual DOM or hooks. Event handlers (`cx.listener(...)`) mutate your struct directly and call `cx.notify()` to schedule the next GPU frame.
5. **Immediate-Mode Canvas (`canvas()`)** — Drop down to raw GPU vector paths (`PathBuilder` + `window.paint_path(...)`) or quads anywhere inside a normal layout tree.

## Tree Structures in GPUI

GPUI projects typically build trees using one of two patterns — both are included here so you can compare them directly:

- **Flattened Virtualized Projection (`examples/tree_view.rs`)** — Used by Zed's Project Panel and Outline. Keep hierarchical nodes in memory, flatten only expanded nodes into `Vec<VisibleRow>`, and render inside `uniform_list()` with `UniformListScrollHandle`. Scales effortlessly to thousands of nodes and makes keyboard navigation (`Up`/`Down`/`Left`/`Right` or `j`/`k`/`h`/`l`) linear and fast.
- **Direct Recursive `div()` (`examples/nested_tree.rs`)** — Render children recursively inside nested `.ml_3().pl_3().border_l_1()` containers. Simple and gives continuous CSS guide lines for free, ideal for small/shallow trees (< ~200 nodes).

## Run the Interactive Showcase & Examples

| Target | Command | What it demonstrates |
| --- | --- | --- |
| **Horizon (3D Carousel)** | `cargo run --example horizon` | 3D cylindrical carousel over topographic contours, left-incoming / right-dismissed flow, Overview zoom-out |
| **Fovea (Live `herdr`)** | `cargo run --example fovea` | Foveated Gravity Lens over live `hc ls` / `hc read` sessions, local priority ranker, spring orbital rotation |
| **Interactive Showcase** | `cargo run` | Tabbed tour starting on **Tree View**, plus Layout, Counter, List, and Canvas |
| **Virtualized Tree View** | `cargo run --example tree_view` | Zed-style flattened tree in `uniform_list`, keyboard nav, node inspector, 5k-node stress toggle |
| **Recursive `div()` Tree** | `cargo run --example nested_tree` | Simple recursive `render_node()` with CSS indent borders |
| **Hello World** | `cargo run --example hello_world` | Minimal window, centered text, and styled colored swatches |
| **Counter + Keys** | `cargo run --example counter` | State mutation, `cx.notify()`, `FocusHandle`, `actions!`, and `KeyBinding` |
| **Grid Layout** | `cargo run --example grid_layout` | Responsive Holy Grail layout using `grid()` and `container_query()` |
| **Uniform List** | `cargo run --example uniform_list` | Virtualized scrolling over 1,000 rows (`uniform_list`) |
| **Custom Painting** | `cargo run --example painting` | `canvas()`, `PathBuilder` fills/gradients, and freehand mouse drawing |

## Chrome Tab Bridge (`chrome-bridge/`)

`horizon` runs a local HTTP bridge on `127.0.0.1:47821`. To stream open Chrome tabs and focus/pop out related tabs directly from the Fovea:

1. Open `chrome://extensions` in Google Chrome and enable **Developer mode**.
2. Click **Load unpacked** and select `chrome-bridge/`.
3. Horizon matches tabs automatically by terminal URLs, workspace/repo name, or explicit `herdr` labels:
   ```sh
   hc label t17 ref_url=http://localhost:3000
   ```
   Click any matched tab pill (or press **`B`**) to focus it, click **`↗`** to pop it into its own window, or toggle **`A`** (*Auto-bring*) so pulling a session into the Fovea brings its browser tab with it.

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
