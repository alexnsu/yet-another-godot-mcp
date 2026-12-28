# `yet-another-godot-mcp` (`godot-mcp`)

> **Heads-up:** This is very much a **hobby project** that I threw together for my own Godot 4 + AI-assisted game dev experiments, and I'm mainly pushing it to GitHub to share it with a friend. It works well for my setup (Windows + Steam Godot 4 + Google Antigravity), and it has a solid test suite, but expect rough edges and zero formal support guarantees. Feel free to poke around, fork it, or steal ideas!

A self-contained **Model Context Protocol (MCP)** server written in Rust (using the [`rmcp`](https://crates.io/crates/rmcp) SDK) that connects an MCP client (built with **Google Antigravity** in mind, though any stdio MCP client should work) directly to **Godot 4.x** for scene authoring, autoload-aware script validation, visual inspection, live editor control, and autonomous runtime playtesting.

> Looking to hook this up to Antigravity? See [`ANTIGRAVITY_SETUP.md`](./ANTIGRAVITY_SETUP.md) for setup instructions.

---

## Project Dependencies

### System Prerequisites
- **Rust toolchain** (`rustc` and `cargo`) supporting **Rust 2024 edition** (Rust 1.85+).
- **Godot Engine 4.x** installed locally (tested against Godot `4.7.2` via Steam on Windows; supports Godot 4.4+ `uid://` workflows).
- **No external runtime dependencies** — no Node.js, no Python, and no loose `.gd` script paths are required once compiled. All GDScript helpers are embedded directly into the binary via `include_str!`.

### Rust Crates (`Cargo.toml`)
| Crate | Purpose |
| :--- | :--- |
| `rmcp` (`3.11`) | Official Rust MCP SDK (stdio JSON-RPC transport, tool macros, schema integration) |
| `tokio` (`1`) | Async runtime for stdio MCP handling, Godot subprocess management, and local TCP bridges |
| `serde` / `serde_json` (`1`) | JSON serialization for MCP payloads, temp-file Godot IPC, and TCP bridge protocols |
| `schemars` (`1.0`) | JSON Schema generation for MCP tool parameters |
| `clap` (`4`) | CLI flags and environment variable configuration |
| `anyhow` (`1`) / `thiserror` (`2`) | Error handling and typed diagnostics |
| `tracing` / `tracing-subscriber` | Structured logging written exclusively to `stderr` |
| `base64` (`0.23`) | Encoding PNG screenshots into inline MCP image blocks |
| `walkdir` (`2`), `tempfile` (`3`), `regex` (`1`), `uuid` (`1`) | Project scanning, temp-file IPC, Godot log/diagnostic parsing, and session IDs |

---

## How to Compile & Run

### 1. Build the Release Binary
```bash
cargo build --release
```

The standalone binary is output to:
- **Windows:** `target\release\godot-mcp.exe`
- **macOS / Linux:** `target/release/godot-mcp`

### 2. Run the Test Suite
```bash
cargo test -- --nocapture
```
This runs unit tests (validation, diagnostic/stderr parsing), in-memory `rmcp` protocol checks, static `--check-only` validation of all 5 embedded GDScript files, mock TCP bridge round-trip tests, and end-to-end integration tests against your local Godot Engine installation.

### 3. CLI Flags & Environment Variables
The server speaks MCP over `stdio` (`stdin`/`stdout`) and logs only to `stderr`:

| Flag | Environment Variable | Default | Description |
| :--- | :--- | :--- | :--- |
| `--godot-path <PATH>` | `GODOT_PATH` | Auto-detected | Path to Godot executable or install folder (auto-scans `PATH`, Steam `libraryfolders.vdf`, macOS bundles, and common Linux paths). |
| `--bridge-host <HOST>` | `GODOT_MCP_BRIDGE_HOST` | `127.0.0.1` | Host for the local Editor Bridge and Runtime Playtest Bridge TCP servers. |
| `--bridge-port <PORT>` | `GODOT_MCP_BRIDGE_PORT` | `6505` | TCP port for `godot_mcp_bridge` (EditorPlugin). |
| `--runtime-port <PORT>` | `GODOT_MCP_RUNTIME_PORT` | `6506` | TCP port for `GodotMcpRuntime` (Runtime Playtest Bridge). |
| `--auto-install-bridge <BOOL>` | `GODOT_MCP_AUTO_BRIDGE` | `true` | Auto-install/enable `godot_mcp_bridge` in `launch_editor`. |
| `--auto-inject-runtime <BOOL>` | `GODOT_MCP_AUTO_RUNTIME` | `true` | Dynamically inject `GodotMcpRuntime` in `run_project`. |
| `--timeout <SECS>` | `GODOT_MCP_TIMEOUT` | `60` | Default timeout (seconds) for headless Godot operations. |
| `--log-level <LEVEL>` | `RUST_LOG` | `info` | Log verbosity (always written to `stderr`). |

---

## Project Structure & Design Decisions

### Directory Layout
```text
.
├── src/
│   ├── main.rs              # CLI entrypoint, stderr-only tracing, stdio MCP server startup
│   ├── config.rs            # CLI flags + env var configuration
│   ├── validation.rs        # Path traversal & class/node safety checks
│   ├── server/
│   │   ├── mod.rs           # rmcp ServerHandler wiring and server metadata
│   │   ├── params.rs        # Strongly-typed tool parameter structs (schemars)
│   │   └── tools.rs         # All 35 MCP tool handlers
│   └── godot/
│       ├── discovery.rs     # Multi-platform + Windows Steam library Godot discovery
│       ├── project.rs       # Direct Rust project.godot parsing & asset inventory
│       ├── operations.rs    # Headless temp-file JSON IPC runner for godot_operations.gd
│       ├── process.rs       # Background game/editor process manager, log/error parsing, validate_script
│       └── bridge.rs        # Local TCP clients for EditorPlugin (6505) and Runtime Bridge (6506)
├── scripts/
│   ├── godot_operations.gd  # Embedded headless scene/node/ClassDB/UID operations script
│   ├── runtime_bootstrap.gd # Embedded SceneTree bootstrap for zero-touch playtest injection
│   └── validate_scripts.gd  # Embedded autoload-aware GDScript validator
├── godot_addon/
│   └── addons/godot_mcp_bridge/
│       ├── plugin.cfg       # EditorPlugin manifest
│       ├── plugin.gd        # Live Godot Editor TCP bridge (127.0.0.1:6505)
│       └── runtime_bridge.gd# Live game playtest TCP bridge (127.0.0.1:6506)
├── godot_live_bridge_test/  # Minimal Godot 4 sandbox project used for manual & live bridge testing
├── tests/
│   └── integration_test.rs  # Protocol, GDScript syntax, mock TCP, and live Godot E2E tests
└── ANTIGRAVITY_SETUP.md     # Step-by-step setup guide for Google Antigravity
```

### Architecture Overview
```text
MCP Client (e.g. Google Antigravity)
   │  MCP over stdio (JSON-RPC)
   ▼
godot-mcp (single Rust binary, rmcp 3.11)
   ├── Direct Rust inspection ──► Steam/PATH Godot discovery, project.godot & asset inventory
   ├── Headless JSON-IPC runner ─► Embedded godot_operations.gd (PackedScene, ClassDB, ProjectSettings, ResourceUID)
   ├── Process & QA manager ────► run_project / get_debug_output / stop_project, autoload-aware validate_script, --import
   ├── Visual verification ─────► capture_scene_screenshot (--write-movie PNG -> inline MCP image block)
   ├── Auto Editor bridge ──────► launch_editor auto-installs godot_mcp_bridge EditorPlugin (127.0.0.1:6505)
   └── Zero-touch Playtest ─────► run_project dynamically injects GodotMcpRuntime (127.0.0.1:6506, zero project edits)
```

### Key Design Decisions & Lessons Learned

1. **Single Self-Contained Rust Binary (`include_str!`)**
   Inspired by earlier Node.js Godot MCP servers (like `Coding-Solo/godot-mcp`), I wanted something fast and self-contained without Node/npm runtime setup or fragile relative script paths. All five GDScript files are compiled directly into the Rust executable with `include_str!` and materialized into temporary files only when Godot needs to execute them. All logs go strictly to `stderr` so `stdout` is never corrupted for MCP JSON-RPC framing.

2. **Engine-Validated Scene Editing over Temp-File JSON IPC**
   Hand-editing `.tscn` files with string manipulation breaks easily on Godot 4 resource headers, sub-resources, and UIDs. Instead, scene authoring tools (`create_scene`, `add_node`, `update_node`, `instantiate_scene`, `connect_signal`, etc.) delegate to `scripts/godot_operations.gd` using Godot's own `PackedScene`, `ClassDB`, `ResourceLoader`, and `ResourceSaver`. Payloads are exchanged via temporary JSON files rather than CLI arguments to avoid Windows command-line length/escaping headaches.

3. **Zero-Touch Runtime Playtesting vs. Auto-Installed Editor Bridge**
   The goal was to make the MCP server as capable as possible *out of the box*, which led to splitting the two live TCP bridges according to how Godot 4 actually works:
   - **Runtime Playtesting (`run_project` + `runtime_playtest_*`, port `6506`) requires zero project modifications.** `run_project` passes a temporary `SceneTree` bootstrap script (`scripts/runtime_bootstrap.gd`) that injects `GodotMcpRuntime` at startup while still loading the project's `[autoload]` singletons, `InputMap`, and `main_scene`. Nothing is written into the target game's `addons/` folder or `project.godot`.
   - **Live Editor Bridge (`launch_editor` + `editor_bridge`, port `6505`) auto-installs by default.** Godot 4 requires `EditorPlugin`s to live under `res://addons/...` and be enabled in `project.godot`, so `launch_editor` automatically installs/enables `addons/godot_mcp_bridge` before launching the editor (can be disabled via `auto_install_bridge: false` or `GODOT_MCP_AUTO_BRIDGE=false`).

4. **Autoload-Aware `validate_script` (and Avoiding Godot's Interactive Debugger Hang)**
   Early on, running `godot --headless --check-only` on individual scripts failed with false `Compile Error`s whenever a script referenced a project autoload singleton (a pain point encountered immediately while building a 2D RPG). Switching to an embedded `SceneTree` validator (`scripts/validate_scripts.gd`) booted inside `--path` fixed autoload resolution — and surfaced a subtle Godot quirk: `--debug` without `--ignore-error-breaks` causes Godot's local stdout debugger to pause interactively on broken scripts and hang forever. Passing `--headless --debug --ignore-error-breaks` (plus `kill_on_drop(true)` in Rust) made validation fast and deterministic.

5. **Real-World Playtesting Ergonomics**
   Several runtime bridge features were added directly from friction hit while playtesting an actual Godot 4 top-down 2D RPG:
   - **Compact, queryable scene state:** Dumping an entire live `SceneTree` with all script vars blows up LLM context windows. `runtime_playtest_state` now scopes `tree` queries by `node_path`, defaults `include_script_vars` to `false`, truncates large arrays/dicts/strings, supports `find` queries (`name_pattern`, `text_contains`, `class_name`, `group`), and supports batch `node_paths` reads.
   - **Full mouse & coordinate support:** `runtime_playtest_input` supports keyboard/action inputs, `click` (tap/press/release, `Control` or `Node2D` targeting, `ScrollContainer` auto-scroll, occlusion/clipping reporting), `mouse_move` (including relative deltas for 3D look), `drag`, `scroll`, and both `canvas_coords` and 2D `world_coords`.
   - **Deterministic timing & atomic sequences:** To avoid MCP round-trip timing drift during action gameplay, `runtime_playtest_mutate` supports `pause`, `resume`, `step_frames`, and `set_time_scale` (with high-priority stepping), and `runtime_playtest_sequence` executes multi-step input/wait/mutation/state/screenshot sequences atomically inside `GodotMcpRuntime`.

---

## Available Tools (35)

### Environment & Project Configuration
| Tool | Description |
| :--- | :--- |
| `get_godot_version` | Detect the local Godot binary, version, and Godot 4.4+ UID capability. |
| `list_projects` | Scan a directory for Godot projects (`project.godot`). |
| `get_project_info` | Parse `project.godot` (renderer, main scene, autoloads, input actions, plugins) and inventory project files. |
| `configure_project_setting` | `get`, `set`, `erase`, `list_section`, `add_autoload`, or `remove_autoload` in `project.godot`. |
| `add_input_action` | Configure or remove `InputMap` bindings (`key:W`, `key:Shift+Space`, `mouse:left`, `joypad_button:0`, `joypad_axis:0:+`). |

### Editor & Runtime Execution
| Tool | Description |
| :--- | :--- |
| `launch_editor` | Launch the Godot Editor GUI (`-e`) for a project (auto-installs `godot_mcp_bridge` by default; supports `--lsp-port` and opening a scene). |
| `run_project` | Start the game in debug mode in the background with stdout/stderr capture and zero-touch `GodotMcpRuntime` injection. |
| `get_debug_output` | Read captured stdout, stderr, exit code, and parsed Godot `Parse Error` / `SCRIPT ERROR` / `WARNING` diagnostics. |
| `stop_project` | Terminate a running session started by `run_project` and return final buffered logs. |
| `run_script` | Execute a standalone `SceneTree` or `MainLoop` GDScript headlessly with custom args. |

### Scene & Node Authoring
| Tool | Description |
| :--- | :--- |
| `create_scene` | Create a new `.tscn` scene with root node type, name, optional script, and initial properties. |
| `inspect_scene` | Inspect full scene hierarchy, scripts, groups, instanced child scene paths, key properties, and persistent signal connections. |
| `add_node` | Add a built-in or global `class_name` node to a scene with properties, script, and persistent groups. |
| `update_node` | Rename, reparent, attach/detach scripts, update properties, or add/remove groups on an existing node. |
| `delete_node` | Delete a non-root node and its subtree from a scene. |
| `instantiate_scene` | Instance a child `.tscn` inside a parent scene while preserving Godot 4 instanced-scene ownership. |
| `connect_signal` | Persistently connect or disconnect signals (`CONNECT_PERSIST`) between nodes in a scene. |
| `load_sprite` | Assign a `Texture2D` resource to a `Sprite2D`, `Sprite3D`, or `TextureRect`. |
| `save_scene` | Resave a scene or save a copy to a new path (`new_path`). |
| `export_mesh_library` | Export `MeshInstance3D` items (and child `CollisionShape3D` shapes) into a `MeshLibrary` resource. |

### Static Validation, Assets, UIDs & Class Docs
| Tool | Description |
| :--- | :--- |
| `validate_script` | Validate a single `.gd` file or the whole project inside its autoload context and report exact parse, compile, and warning diagnostics. |
| `import_resources` | Run `--headless --import` so newly created textures, audio, and 3D models get `.import` metadata. |
| `get_uid` | Read the `uid://` identifier for any Godot 4.4+ scene, script, resource, or asset. |
| `update_project_uids` | Resave `.tscn`/`.tres` files and generate missing `.uid` sidecar files across a project. |
| `get_class_docs` | Query `ClassDB` directly from your local Godot binary (search classes or inspect methods, properties, signals, and enums). |

### Visual Verification, Live Editor Bridge & Autonomous Playtesting
| Tool | Description |
| :--- | :--- |
| `capture_scene_screenshot` | Render a scene for a few frames via `--write-movie` and return an inline PNG image (`ContentBlock::image`). |
| `record_scene_movie` | Record a scene for a specified duration or frame count via `--write-movie` to `.ogv` (compact), `.avi`, or `.png` sequence with custom resolution, FPS, quality, and audio muting/minimization. |
| `install_editor_bridge` | Install the embedded `addons/godot_mcp_bridge` EditorPlugin and `GodotMcpRuntime` autoload into a project. |
| `editor_bridge` | Talk to a running Godot Editor over `127.0.0.1:6505` (`ping`, `get_editor_state`, `reload_filesystem`, `open_scene`, `play_*`, `stop_playing`, `capture_editor_screenshot`). |
| `runtime_playtest_state` | Inspect a running game over `127.0.0.1:6506` (`ping`, scoped `tree`, single/batch `node`, or `find`). |
| `runtime_playtest_input` | Inject live inputs (`action`, `key`, `click`, `mouse_move`, `drag`, `scroll`, `wait`) with `canvas_coords` and 2D `world_coords`. |
| `runtime_playtest_screenshot` | Capture a live PNG screenshot of the currently running game viewport mid-playtest. |
| `runtime_playtest_mutate` | Mutate properties, call methods, switch/reload scenes, or control execution (`pause`, `resume`, `step_frames`, `set_time_scale`). |
| `runtime_playtest_sequence` | Execute an ordered multi-step sequence of inputs, waits, pause/step controls, mutations, state reads, and screenshots atomically inside `GodotMcpRuntime`. |
| `runtime_playtest_profile` | Capture time-windowed or start/stop performance profiles (`Performance` monitors, spike/hitch detection, opt-in per-viewport GPU/CPU render timing, boot profiling, and optional JSON export). |
