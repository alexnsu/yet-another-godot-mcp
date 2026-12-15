# Adding `godot-mcp` to Google Antigravity

This guide walks step by step through building the Rust `godot-mcp` server, registering it in Google Antigravity (**Antigravity App**, **Antigravity IDE**, or **Antigravity CLI**), verifying the connection, and optionally enabling the live Godot Editor Bridge.

---

## Prerequisites

1. **Rust toolchain** (`rustc` and `cargo` installed).
2. **Godot Engine 4.x** installed locally (for example via Steam at `E:\SteamLibrary\steamapps\common\Godot Engine\godot.windows.opt.tools.64.exe`).

---

## Step 1: Build the Release Binary

Open a terminal in `e:\ai_projects\godot_mcp` and build the optimized standalone executable:

```powershell
cd e:\ai_projects\godot_mcp
cargo build --release
```

Confirm the binary exists:

```powershell
Test-Path E:\ai_projects\godot_mcp\target\release\godot-mcp.exe
```

You should now have a self-contained binary at:
```text
E:\ai_projects\godot_mcp\target\release\godot-mcp.exe
```
*(No Node.js, Python, or external `.gd` script paths are required at runtime — all GDScript helpers are embedded directly inside `godot-mcp.exe`.)*

---

## Step 2: Choose Where to Configure Antigravity (`mcp_config.json`)

Antigravity reads MCP server definitions from `mcp_config.json`:

| Scope | File Path (Windows) | File Path (macOS / Linux) | Applies To |
| :--- | :--- | :--- | :--- |
| **Global** *(Recommended)* | `%USERPROFILE%\.gemini\config\mcp_config.json` | `~/.gemini/config/mcp_config.json` | All projects and conversations |
| **Workspace** | `<your-godot-project>\.agents\mcp_config.json` | `<your-godot-project>/.agents/mcp_config.json` | Only that specific Godot project |

### Opening the Config File From the UI

- **Antigravity App**:
  1. Click **Customizations** in the left sidebar.
  2. Click **Installed** and scroll to **MCP Servers**.
  3. Click **Copy Config File Path** in the section header, then open that JSON file in your editor.
- **Antigravity IDE**:
  1. Click **…** at the top of the agent side panel and choose **MCP Servers**.
  2. Click **Manage MCP Servers**.
  3. Click **View raw config** to open `mcp_config.json` directly.
- **Antigravity CLI**:
  - Edit `%USERPROFILE%\.gemini\config\mcp_config.json` (or `<workspace>\.agents\mcp_config.json`) directly, or type `/mcp` in the prompt panel to inspect/reload connected servers.

---

## Step 3: Add `godot` to `mcp_config.json`

> **JSON Path Rule on Windows:** Always escape backslashes (`\\`) or use forward slashes (`/`) inside JSON strings.

### Option A: Minimal Config (Relies on Auto-Detection)

`godot-mcp` automatically searches `PATH`, `GODOT_PATH`, and Steam library folders (`libraryfolders.vdf` / `<Drive>:\SteamLibrary\steamapps\common\Godot Engine`).

If `mcp_config.json` already exists, merge the `"godot"` block inside the existing `"mcpServers"` object rather than overwriting your other servers:

```json
{
  "mcpServers": {
    "godot": {
      "command": "E:\\ai_projects\\godot_mcp\\target\\release\\godot-mcp.exe"
    }
  }
}
```

### Option B: Recommended Config (Explicit Steam Godot Path, Longer Timeout, Eager Core Tools)

Setting `GODOT_PATH` guarantees instant lookup, `timeoutSeconds: 300` gives plenty of headroom for large `import_resources` or screenshot runs, and marking your most frequent tools `"eager": true` skips Antigravity's lazy schema-read step for those tools:

```json
{
  "mcpServers": {
    "godot": {
      "command": "E:\\ai_projects\\godot_mcp\\target\\release\\godot-mcp.exe",
      "args": [],
      "env": {
        "GODOT_PATH": "E:\\SteamLibrary\\steamapps\\common\\Godot Engine\\godot.windows.opt.tools.64.exe",
        "RUST_LOG": "info"
      },
      "timeoutSeconds": 300,
      "tools": {
        "get_project_info": { "eager": true },
        "inspect_scene": { "eager": true },
        "validate_script": { "eager": true },
        "run_project": { "eager": true },
        "get_debug_output": { "eager": true },
        "stop_project": { "eager": true },
        "runtime_playtest_state": { "eager": true },
        "runtime_playtest_input": { "eager": true },
        "runtime_playtest_screenshot": { "eager": true },
        "capture_scene_screenshot": { "eager": true }
      }
    }
  }
}
```

*(Note: All other tools stay lazy-loaded by default so they don't bloat Antigravity's context window when unused.)*

---

## Step 4: Reload & Verify the Connection in Antigravity

1. Save `mcp_config.json`.
2. Reload the server:
   - **Antigravity App**: **Customizations → Installed → MCP Servers → More actions (⋮) → Restart** next to `godot`.
   - **Antigravity IDE**: Open **… → MCP Servers → Manage MCP Servers** and refresh/restart `godot`.
   - **Antigravity CLI**: Run `/mcp` in the prompt panel and reload if needed.
3. Confirm `godot` shows a green/active status and lists **33 tools**.
4. Test it in a new Antigravity chat with a prompt such as:
   > *"Call `get_godot_version` to confirm the Godot MCP server is connected and check my installed Godot version."*

You should see Antigravity report your Godot version (for example `4.7.2.stable.steam.ed1daf0bf`) and executable path.

---

## Step 5 (Optional): Allowlist Godot MCP Tools in Permissions

By default, Antigravity prompts for approval before running MCP tools. If you want smoother iteration on trusted local game projects:

- In **Antigravity App → Settings → Permission Grants** (global or per-project), you can add allow rules using Antigravity's MCP policy syntax:
  - `mcp(godot/get_godot_version)`, `mcp(godot/get_project_info)`, `mcp(godot/inspect_scene)`, `mcp(godot/validate_script)`, `mcp(godot/get_class_docs)` to auto-allow read/validation tools.
  - `mcp(godot/*)` to auto-allow all tools from this server.

---

## Step 6: Live Playtesting & Godot Editor Bridge (Enabled by Default)

Both capabilities work out of the box with no manual setup required:

1. **Autonomous Runtime Playtesting (`run_project` + `runtime_playtest_*`) — Zero Project Changes**:
   - Whenever Antigravity launches your game via `run_project`, `godot-mcp` dynamically injects `GodotMcpRuntime` at launch using a temporary bootstrap script—**no files are added to your project and `project.godot` is not modified**.
   - `runtime_playtest_state`, `runtime_playtest_input`, `runtime_playtest_screenshot`, `runtime_playtest_mutate`, and `runtime_playtest_sequence` work immediately on `127.0.0.1:6506` (override with `GODOT_MCP_RUNTIME_PORT` or opt out with `"GODOT_MCP_AUTO_RUNTIME": "false"`).
2. **Live Godot Editor Bridge (`launch_editor` + `editor_bridge`) — Auto-Installed by Default**:
   - Because Godot 4 requires `EditorPlugin`s to exist under `addons/` and be enabled in `project.godot`, `launch_editor` automatically installs and enables `addons/godot_mcp_bridge` (`plugin.cfg`, `plugin.gd`, `runtime_bridge.gd`) before opening the Godot Editor.
   - `editor_bridge` (`ping`, `get_editor_state`, `reload_filesystem`, `open_scene`, `play_*`, `stop_playing`, `capture_editor_screenshot`) then works immediately on `127.0.0.1:6505` (override with `GODOT_MCP_BRIDGE_PORT`).
   - *Manual Editor Launch Note*: If you opened the Godot Editor yourself without `launch_editor`, ask Antigravity to run `install_editor_bridge` once, then choose **Project → Reload Current Project** in Godot.
   - *Opting Out*: Pass `auto_install_bridge: false` to `launch_editor`, or set `"GODOT_MCP_AUTO_BRIDGE": "false"` in `env` inside `mcp_config.json`.

---

## Step 7: Troubleshooting

- **"Could not find a Godot executable"**:
  - Set `"GODOT_PATH"` in `env` inside `mcp_config.json` to `E:\\SteamLibrary\\steamapps\\common\\Godot Engine\\godot.windows.opt.tools.64.exe` (or whichever Godot 4 `.exe` you use).
- **Tools appear stale or server won't start after rebuilding**:
  - Make sure Antigravity isn't holding a lock on `godot-mcp.exe` during `cargo build --release`: disable or stop the `godot` server in Antigravity before rebuilding, then click **Restart**.
- **Debugging server logs**:
  - `godot-mcp` writes all diagnostic logs to `stderr` (never `stdout`, which carries MCP JSON-RPC). Set `"RUST_LOG": "debug"` in `env` and inspect server logs from Antigravity's MCP Manager (`/mcp` in CLI or MCP status panel).
- **Textures fail to load in `load_sprite`**:
  - Newly added PNG/SVG files on disk need Godot `.import` metadata first; run `import_resources` and retry `load_sprite`.
