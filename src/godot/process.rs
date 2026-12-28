use std::{
    collections::{HashMap, VecDeque},
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
    time::{Duration, Instant},
};

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tempfile::TempDir;
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::{Child, Command},
    sync::{Mutex, OnceCell},
};
use walkdir::WalkDir;

use crate::{
    godot::{bridge::RUNTIME_BRIDGE_GD, materialize_temp_script},
    validation::{normalize_host_path, to_res_path},
};

pub const RUNTIME_BOOTSTRAP_SCRIPT: &str = include_str!("../../scripts/runtime_bootstrap.gd");
pub const VALIDATE_SCRIPTS_GD: &str = include_str!("../../scripts/validate_scripts.gd");

const VALIDATE_BEGIN_MARKER: &str = "@@MCP_VALIDATE_BEGIN@@";
const VALIDATE_END_MARKER: &str = "@@MCP_VALIDATE_END@@";

const MAX_LOG_LINES_PER_STREAM: usize = 5_000;

/// Structured error or warning parsed from Godot console output.
#[derive(Debug, Clone, Serialize)]
pub struct Diagnostic {
    pub severity: String,
    pub file: Option<String>,
    pub line: Option<u32>,
    pub message: String,
}

/// Extracts Godot `Parse Error`, `SCRIPT ERROR`, `ERROR`, and `WARNING` entries.
pub fn parse_godot_diagnostics(text: &str) -> Vec<Diagnostic> {
    let loc_re = Regex::new(r"(res://[^\s:]+):(\d+)").ok();
    let mut out = Vec::new();
    let lines: Vec<&str> = text.lines().collect();

    for (idx, raw) in lines.iter().enumerate() {
        let trimmed = raw.trim();
        let severity = if trimmed.contains("Parse Error:") {
            Some("parse_error")
        } else if trimmed.starts_with("SCRIPT ERROR:") || trimmed.contains("SCRIPT ERROR:") {
            Some("script_error")
        } else if trimmed.contains("Compile Error:") {
            Some("compile_error")
        } else if trimmed.starts_with("ERROR:") {
            Some("error")
        } else if trimmed.starts_with("WARNING:") {
            Some("warning")
        } else {
            None
        };

        let Some(sev) = severity else {
            continue;
        };

        let mut file = None;
        let mut line_no = None;
        if let Some(re) = &loc_re {
            if let Some(caps) = re.captures(trimmed) {
                file = caps.get(1).map(|m| m.as_str().to_string());
                line_no = caps.get(2).and_then(|m| m.as_str().parse::<u32>().ok());
            } else if let Some(next_line) = lines.get(idx + 1)
                && let Some(caps) = re.captures(next_line)
            {
                file = caps.get(1).map(|m| m.as_str().to_string());
                line_no = caps.get(2).and_then(|m| m.as_str().parse::<u32>().ok());
            }
        }

        out.push(Diagnostic {
            severity: sev.to_string(),
            file,
            line: line_no,
            message: trimmed.to_string(),
        });
    }

    out
}

/// Godot 4 `--check-only` / script loading often returns exit code 0 even when script/parse errors occur.
/// Always combine exit code and output scanning.
pub fn has_script_or_parse_errors(stdout: &str, stderr: &str) -> bool {
    let combined = format!("{stdout}\n{stderr}");
    combined.lines().any(|line| {
        let t = line.trim();
        t.contains("Parse Error:")
            || t.contains("Compile Error:")
            || t.contains("SCRIPT ERROR:")
            || t.starts_with("ERROR:")
            || t.contains("Failed to load script")
    })
}

/// Splits `validate_scripts.gd` stderr output by per-script begin/end markers,
/// discarding any unrelated startup/shutdown output outside the marker brackets.
pub fn split_validator_stderr(stderr: &str) -> HashMap<String, String> {
    let mut map: HashMap<String, String> = HashMap::new();
    let mut current: Option<String> = None;
    let mut buf = String::new();

    for line in stderr.lines() {
        let trimmed = line.trim();
        if let Some(script) = trimmed.strip_prefix(VALIDATE_BEGIN_MARKER) {
            if let Some(prev) = current.take() {
                let entry = map.entry(prev).or_default();
                if !buf.is_empty() {
                    if !entry.is_empty() {
                        entry.push('\n');
                    }
                    entry.push_str(&buf);
                }
                buf.clear();
            }
            current = Some(script.trim().to_string());
            continue;
        }
        if let Some(script) = trimmed.strip_prefix(VALIDATE_END_MARKER) {
            let end_script = script.trim();
            if let Some(cur) = current.take() {
                if (cur == end_script || !buf.is_empty()) && !buf.is_empty() {
                    let entry = map.entry(cur).or_default();
                    if !entry.is_empty() {
                        entry.push('\n');
                    }
                    entry.push_str(&buf);
                }
                buf.clear();
            }
            continue;
        }
        if current.is_some() {
            if !buf.is_empty() {
                buf.push('\n');
            }
            buf.push_str(line);
        }
    }

    if let Some(cur) = current.take()
        && !buf.is_empty()
    {
        let entry = map.entry(cur).or_default();
        if !entry.is_empty() {
            entry.push('\n');
        }
        entry.push_str(&buf);
    }

    map
}

#[derive(Debug, Default)]
struct StreamBuffer {
    lines: VecDeque<String>,
    dropped: usize,
}

impl StreamBuffer {
    fn push(&mut self, line: String) {
        if self.lines.len() >= MAX_LOG_LINES_PER_STREAM {
            self.lines.pop_front();
            self.dropped += 1;
        }
        self.lines.push_back(line);
    }

    fn snapshot(&mut self, tail_lines: usize, clear: bool) -> (Vec<String>, usize) {
        let total = self.lines.len();
        let skip = if tail_lines == 0 || tail_lines >= total {
            0
        } else {
            total - tail_lines
        };
        let items: Vec<String> = self.lines.iter().skip(skip).cloned().collect();
        let dropped = self.dropped;
        if clear {
            self.lines.clear();
            self.dropped = 0;
        }
        (items, dropped)
    }
}

#[derive(Debug)]
struct ManagedSession {
    child: Child,
    pid: u32,
    project_path: PathBuf,
    scene: Option<String>,
    started_at: Instant,
    stdout_buf: Arc<Mutex<StreamBuffer>>,
    stderr_buf: Arc<Mutex<StreamBuffer>>,
    exit_code: Option<i32>,
}

/// Options for running a Godot project in the background.
#[derive(Debug, Clone)]
pub struct RunProjectOptions {
    pub scene: Option<String>,
    pub headless: bool,
    pub debug_collisions: bool,
    pub debug_navigation: bool,
    pub user_args: Vec<String>,
    pub inject_runtime_bridge: bool,
    pub runtime_port: u16,
    pub profile_on_start: bool,
    pub profile_duration_ms: Option<u32>,
    pub profile_measure_gpu: bool,
}

/// Captured debug output for an active or exited project session.
#[derive(Debug, Clone, Serialize)]
pub struct DebugOutputReport {
    pub session_id: String,
    pub pid: u32,
    pub project_path: String,
    pub scene: Option<String>,
    pub running: bool,
    pub exit_code: Option<i32>,
    pub elapsed_secs: f64,
    pub stdout: Vec<String>,
    pub stderr: Vec<String>,
    pub dropped_stdout_lines: usize,
    pub dropped_stderr_lines: usize,
    pub diagnostics: Vec<Diagnostic>,
}

/// Result of running a standalone GDScript via `--headless --script`.
#[derive(Debug, Clone, Serialize)]
pub struct ScriptRunReport {
    pub script: String,
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
    pub diagnostics: Vec<Diagnostic>,
}

/// Validation result for a single GDScript file.
#[derive(Debug, Clone, Serialize)]
pub struct SingleScriptValidation {
    pub script: String,
    pub valid: bool,
    pub exit_code: i32,
    pub diagnostics: Vec<Diagnostic>,
    pub raw_stderr: String,
}

/// Aggregate result for `validate_script`.
#[derive(Debug, Clone, Serialize)]
pub struct ScriptValidationReport {
    pub all_valid: bool,
    pub checked_count: usize,
    pub failed_count: usize,
    pub results: Vec<SingleScriptValidation>,
}

/// Options for rendering a visual screenshot with Godot Movie Maker mode.
#[derive(Debug, Clone)]
pub struct ScreenshotOptions {
    pub scene: Option<String>,
    pub width: u32,
    pub height: u32,
    pub wait_frames: u32,
    pub fps: u32,
    pub debug_collisions: bool,
    pub debug_navigation: bool,
    pub save_to_path: Option<PathBuf>,
    pub timeout_secs: u64,
}

/// Captured PNG screenshot and metadata.
#[derive(Debug, Clone)]
pub struct ScreenshotResult {
    pub png_bytes: Vec<u8>,
    pub frame_count: usize,
    pub saved_path: Option<PathBuf>,
    pub stdout: String,
    pub stderr: String,
}

/// Supported Godot `--write-movie` container/output formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MovieFormat {
    Ogv,
    Avi,
    PngSequence,
}

impl MovieFormat {
    pub fn from_output_path(path: &Path) -> Result<Self, String> {
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase());
        match ext.as_deref() {
            Some("ogv") => Ok(Self::Ogv),
            Some("avi") => Ok(Self::Avi),
            Some("png") => Ok(Self::PngSequence),
            Some(other) => Err(format!(
                "Unsupported movie file extension '.{other}'. Godot --write-movie supports '.ogv' (compact Theora/Vorbis, recommended), '.avi' (MJPEG/PCM), and '.png' (PNG frame sequence)."
            )),
            None => Err(
                "output_path must include a supported movie extension: '.ogv', '.avi', or '.png'."
                    .to_string(),
            ),
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Ogv => "ogv",
            Self::Avi => "avi",
            Self::PngSequence => "png_sequence",
        }
    }
}

/// Options for recording a video with Godot Movie Maker mode (`--write-movie`).
#[derive(Debug, Clone)]
pub struct MovieRecordOptions {
    pub output_path: PathBuf,
    pub format: MovieFormat,
    pub scene: Option<String>,
    pub frames: u32,
    pub fps: u32,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub disable_audio: bool,
    pub video_quality: Option<f32>,
    pub disable_vsync: bool,
    pub debug_collisions: bool,
    pub debug_navigation: bool,
    pub timeout_secs: u64,
}

/// Metadata returned after recording a movie with `--write-movie`.
#[derive(Debug, Clone, Serialize)]
pub struct MovieRecordResult {
    pub recorded: bool,
    pub output_path: String,
    pub format: MovieFormat,
    pub scene: Option<String>,
    pub requested_fps: u32,
    pub requested_frames: u32,
    pub recorded_width: Option<u32>,
    pub recorded_height: Option<u32>,
    pub frames_rendered: u32,
    pub duration_secs: f64,
    pub file_size_bytes: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frame_files_count: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_frame_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_frame_path: Option<String>,
    pub audio_disabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audio_note: Option<String>,
    pub diagnostics: Vec<Diagnostic>,
}

/// RAII guard that restores or removes `<project_dir>/override.cfg` on drop.
struct OverrideCfgGuard {
    path: PathBuf,
    original: Option<Vec<u8>>,
}

impl Drop for OverrideCfgGuard {
    fn drop(&mut self) {
        match &self.original {
            Some(bytes) => {
                let _ = std::fs::write(&self.path, bytes);
            }
            None => {
                let _ = std::fs::remove_file(&self.path);
            }
        }
    }
}

/// Merges `[section] key=value` overrides into an existing Godot ConfigFile string
/// without adding a UTF-8 BOM.
pub fn merge_godot_cfg(existing: &str, updates: &[(&str, &str, String)]) -> String {
    let clean = existing.strip_prefix('\u{feff}').unwrap_or(existing);
    let mut section_order: Vec<String> = Vec::new();
    let mut sections: HashMap<String, Vec<String>> = HashMap::new();
    let mut current_section = String::new();

    for raw_line in clean.lines() {
        let trimmed = raw_line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') && trimmed.len() > 2 {
            current_section = trimmed[1..trimmed.len() - 1].trim().to_string();
            if !sections.contains_key(&current_section) {
                section_order.push(current_section.clone());
                sections.insert(current_section.clone(), Vec::new());
            }
        } else {
            if !sections.contains_key(&current_section) {
                section_order.push(current_section.clone());
                sections.insert(current_section.clone(), Vec::new());
            }
            sections
                .get_mut(&current_section)
                .expect("section exists")
                .push(raw_line.to_string());
        }
    }

    for (section, key, value) in updates {
        let sec_name = (*section).to_string();
        if !sections.contains_key(&sec_name) {
            section_order.push(sec_name.clone());
            sections.insert(sec_name.clone(), Vec::new());
        }
        let lines = sections.get_mut(&sec_name).expect("section exists");
        let prefix = format!("{key}=");
        let replacement = format!("{key}={value}");
        let mut replaced = false;
        for line in lines.iter_mut() {
            if line.trim_start().starts_with(&prefix) {
                *line = replacement.clone();
                replaced = true;
                break;
            }
        }
        if !replaced {
            lines.push(replacement);
        }
    }

    let mut out = String::new();
    for sec in section_order {
        let lines = sections.remove(&sec).unwrap_or_default();
        if !sec.is_empty() {
            if !out.is_empty() && !out.ends_with("\n\n") {
                if !out.ends_with('\n') {
                    out.push('\n');
                }
                out.push('\n');
            }
            out.push('[');
            out.push_str(&sec);
            out.push_str("]\n");
        }
        for line in lines {
            if sec.is_empty() && line.trim().is_empty() {
                continue;
            }
            out.push_str(&line);
            out.push('\n');
        }
    }
    out
}

/// Parses actual recorded `(width, height)` from Godot's Movie Maker stdout line:
/// `Movie Maker mode enabled, recording movie in 640×360 @ 15 FPS...`
pub fn parse_movie_resolution(stdout: &str) -> Option<(u32, u32)> {
    let re = Regex::new(r"recording movie in (\d+)[×x](\d+)\s*@").ok()?;
    let caps = re.captures(stdout)?;
    let w = caps.get(1)?.as_str().parse::<u32>().ok()?;
    let h = caps.get(2)?.as_str().parse::<u32>().ok()?;
    Some((w, h))
}

/// Parses actual rendered frame count from Godot's Movie Maker summary line:
/// `30 frames at 15 FPS (movie length: ...)`
pub fn parse_movie_frames_rendered(stdout: &str) -> Option<u32> {
    let re = Regex::new(r"(?m)^(\d+)\s+frames at \d+\s+FPS\b").ok()?;
    let caps = re.captures(stdout)?;
    caps.get(1)?.as_str().parse::<u32>().ok()
}

#[derive(Debug, Deserialize)]
struct ValidatorScriptEntry {
    script: String,
    loaded: bool,
    can_instantiate: bool,
    #[serde(default)]
    is_abstract: bool,
    #[serde(default)]
    load_error: String,
}

#[derive(Debug, Deserialize)]
struct ValidatorScriptOutput {
    results: Vec<ValidatorScriptEntry>,
}

/// Coordinates background Godot project sessions and one-shot CLI operations.
#[derive(Debug, Default)]
pub struct ProcessManager {
    sessions: Arc<Mutex<HashMap<String, ManagedSession>>>,
    runtime_scripts: OnceCell<(PathBuf, PathBuf)>,
    validator_script: OnceCell<PathBuf>,
    override_cfg_lock: Arc<Mutex<()>>,
}

impl ProcessManager {
    pub fn new() -> Self {
        Self {
            sessions: Arc::new(Mutex::new(HashMap::new())),
            runtime_scripts: OnceCell::new(),
            validator_script: OnceCell::new(),
            override_cfg_lock: Arc::new(Mutex::new(())),
        }
    }

    async fn ensure_validator_script(&self) -> Result<&PathBuf, String> {
        self.validator_script
            .get_or_try_init(|| {
                materialize_temp_script("godot-mcp-rust-validate-scripts-v1.gd", VALIDATE_SCRIPTS_GD)
            })
            .await
    }

    async fn ensure_runtime_scripts(&self) -> Result<&(PathBuf, PathBuf), String> {
        self.runtime_scripts
            .get_or_try_init(|| async {
                let bootstrap = materialize_temp_script(
                    "godot-mcp-rust-runtime-bootstrap-v1.gd",
                    RUNTIME_BOOTSTRAP_SCRIPT,
                )
                .await?;
                let bridge = materialize_temp_script(
                    "godot-mcp-rust-runtime-bridge-v1.gd",
                    RUNTIME_BRIDGE_GD,
                )
                .await?;
                Ok((bootstrap, bridge))
            })
            .await
    }

    /// Launches the Godot Editor GUI (`-e`) detached from the MCP server stdio streams.
    pub fn launch_editor(
        &self,
        godot_exe: &Path,
        project_path: &Path,
        scene: Option<&str>,
        lsp_port: Option<u16>,
        bridge_port: Option<u16>,
        runtime_port: Option<u16>,
    ) -> Result<u32, String> {
        let mut cmd = std::process::Command::new(godot_exe);
        cmd.arg("-e").arg("--path").arg(project_path);

        if let Some(sc) = scene {
            cmd.arg("--scene").arg(sc);
        }
        if let Some(port) = lsp_port {
            cmd.arg("--lsp-port").arg(port.to_string());
        }
        if let Some(bp) = bridge_port {
            cmd.env("GODOT_MCP_BRIDGE_PORT", bp.to_string());
        }
        if let Some(rp) = runtime_port {
            cmd.env("GODOT_MCP_RUNTIME_PORT", rp.to_string());
        }

        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());

        let child = cmd
            .spawn()
            .map_err(|e| format!("Failed to launch Godot editor: {e}"))?;
        Ok(child.id())
    }

    /// Starts a managed Godot project run (`run_project`), replacing any prior session
    /// with the same `session_id`.
    pub async fn run_project(
        &self,
        godot_exe: &Path,
        session_id: &str,
        project_path: &Path,
        options: RunProjectOptions,
    ) -> Result<u32, String> {
        // Clean up any existing session with the same ID first.
        if let Some(mut prev) = self.sessions.lock().await.remove(session_id) {
            let _ = prev.child.kill().await;
            let _ = prev.child.wait().await;
        }

        let mut cmd = Command::new(godot_exe);
        cmd.arg("--no-header").arg("--path").arg(project_path);

        if options.headless {
            cmd.arg("--headless");
        }
        cmd.arg("--debug");

        if options.debug_collisions {
            cmd.arg("--debug-collisions");
        }
        if options.debug_navigation {
            cmd.arg("--debug-navigation");
        }

        if options.inject_runtime_bridge {
            let (bootstrap_path, bridge_path) = self.ensure_runtime_scripts().await?;
            cmd.arg("--script")
                .arg(bootstrap_path)
                .env("GODOT_MCP_RUNTIME_SCRIPT", bridge_path)
                .env("GODOT_MCP_RUNTIME_PORT", options.runtime_port.to_string())
                .env("GODOT_MCP_RUNTIME_ENABLE", "1")
                .env(
                    "GODOT_MCP_TARGET_SCENE",
                    options.scene.as_deref().unwrap_or(""),
                );
        } else if let Some(scene) = &options.scene {
            cmd.arg("--scene").arg(scene);
        }

        if options.profile_on_start {
            cmd.env("GODOT_MCP_PROFILE_ON_START", "1");
            if let Some(dur_ms) = options.profile_duration_ms
                && dur_ms > 0
            {
                cmd.env("GODOT_MCP_PROFILE_DURATION_MS", dur_ms.to_string());
            }
            if options.profile_measure_gpu {
                cmd.env("GODOT_MCP_PROFILE_MEASURE_GPU", "1");
            }
        }

        if !options.user_args.is_empty() {
            cmd.arg("--");
            for arg in &options.user_args {
                cmd.arg(arg);
            }
        }

        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("Failed to spawn Godot project: {e}"))?;
        let pid = child.id().unwrap_or(0);

        let stdout_buf = Arc::new(Mutex::new(StreamBuffer::default()));
        let stderr_buf = Arc::new(Mutex::new(StreamBuffer::default()));

        if let Some(stdout) = child.stdout.take() {
            let buf = Arc::clone(&stdout_buf);
            tokio::spawn(async move {
                let mut lines = BufReader::new(stdout).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    buf.lock().await.push(line);
                }
            });
        }

        if let Some(stderr) = child.stderr.take() {
            let buf = Arc::clone(&stderr_buf);
            tokio::spawn(async move {
                let mut lines = BufReader::new(stderr).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    buf.lock().await.push(line);
                }
            });
        }

        let session = ManagedSession {
            child,
            pid,
            project_path: project_path.to_path_buf(),
            scene: options.scene,
            started_at: Instant::now(),
            stdout_buf,
            stderr_buf,
            exit_code: None,
        };

        self.sessions
            .lock()
            .await
            .insert(session_id.to_string(), session);
        Ok(pid)
    }

    /// Reads captured stdout/stderr and parsed diagnostics for `session_id`.
    pub async fn get_debug_output(
        &self,
        session_id: &str,
        clear: bool,
        tail_lines: usize,
    ) -> Result<DebugOutputReport, String> {
        let mut sessions = self.sessions.lock().await;
        if !sessions.contains_key(session_id) {
            let active: Vec<String> = sessions.keys().cloned().collect();
            return Err(if active.is_empty() {
                format!(
                    "No managed project session named '{session_id}'. Start one with run_project first."
                )
            } else {
                format!(
                    "No managed project session named '{session_id}'. Active sessions: {}",
                    active.join(", ")
                )
            });
        }
        let session = sessions.get_mut(session_id).expect("checked contains_key");

        if session.exit_code.is_none()
            && let Ok(Some(status)) = session.child.try_wait()
        {
            session.exit_code = Some(status.code().unwrap_or(-1));
            // Give reader tasks a brief moment to flush remaining buffered lines.
            tokio::time::sleep(Duration::from_millis(50)).await;
        }

        let (stdout, dropped_stdout_lines) =
            session.stdout_buf.lock().await.snapshot(tail_lines, clear);
        let (stderr, dropped_stderr_lines) =
            session.stderr_buf.lock().await.snapshot(tail_lines, clear);

        let mut combined = stdout.join("\n");
        if !stderr.is_empty() {
            combined.push('\n');
            combined.push_str(&stderr.join("\n"));
        }
        let diagnostics = parse_godot_diagnostics(&combined);

        Ok(DebugOutputReport {
            session_id: session_id.to_string(),
            pid: session.pid,
            project_path: session.project_path.display().to_string(),
            scene: session.scene.clone(),
            running: session.exit_code.is_none(),
            exit_code: session.exit_code,
            elapsed_secs: session.started_at.elapsed().as_secs_f64(),
            stdout,
            stderr,
            dropped_stdout_lines,
            dropped_stderr_lines,
            diagnostics,
        })
    }

    /// Stops one managed session (or all sessions if `session_id` is `None`).
    pub async fn stop_project(
        &self,
        session_id: Option<&str>,
    ) -> Result<Vec<DebugOutputReport>, String> {
        let drained: Vec<(String, ManagedSession)> = {
            let mut sessions = self.sessions.lock().await;
            match session_id {
                Some(id) => {
                    let s = sessions.remove(id).ok_or_else(|| {
                        format!("No managed project session named '{id}' is currently tracked.")
                    })?;
                    vec![(id.to_string(), s)]
                }
                None => sessions.drain().collect(),
            }
        };

        let mut reports = Vec::new();
        for (id, mut session) in drained {
            if session.exit_code.is_none() {
                match session.child.try_wait() {
                    Ok(Some(status)) => {
                        session.exit_code = Some(status.code().unwrap_or(-1));
                    }
                    _ => {
                        let _ = session.child.kill().await;
                        if let Ok(status) = session.child.wait().await {
                            session.exit_code = Some(status.code().unwrap_or(-1));
                        }
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(50)).await;

            let (stdout, dropped_stdout_lines) =
                session.stdout_buf.lock().await.snapshot(500, false);
            let (stderr, dropped_stderr_lines) =
                session.stderr_buf.lock().await.snapshot(500, false);
            let combined = format!("{}\n{}", stdout.join("\n"), stderr.join("\n"));
            let diagnostics = parse_godot_diagnostics(&combined);

            reports.push(DebugOutputReport {
                session_id: id,
                pid: session.pid,
                project_path: session.project_path.display().to_string(),
                scene: session.scene,
                running: false,
                exit_code: session.exit_code,
                elapsed_secs: session.started_at.elapsed().as_secs_f64(),
                stdout,
                stderr,
                dropped_stdout_lines,
                dropped_stderr_lines,
                diagnostics,
            });
        }

        Ok(reports)
    }

    /// Terminates all tracked project processes on server shutdown.
    pub async fn stop_all(&self) {
        let _ = self.stop_project(None).await;
    }

    /// Runs a standalone GDScript (`extends SceneTree` or `extends MainLoop`) headlessly.
    pub async fn run_script(
        &self,
        godot_exe: &Path,
        project_path: &Path,
        script_res_path: &str,
        user_args: &[String],
        timeout_secs: u64,
    ) -> Result<ScriptRunReport, String> {
        let mut cmd = Command::new(godot_exe);
        cmd.arg("--headless")
            .arg("--no-header")
            .arg("--path")
            .arg(project_path)
            .arg("--script")
            .arg(script_res_path);

        if !user_args.is_empty() {
            cmd.arg("--");
            for arg in user_args {
                cmd.arg(arg);
            }
        }

        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        let output = tokio::time::timeout(Duration::from_secs(timeout_secs), cmd.output())
            .await
            .map_err(|_| format!("run_script timed out after {timeout_secs}s"))?
            .map_err(|e| format!("Failed to run script '{script_res_path}': {e}"))?;

        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        let exit_code = output.status.code().unwrap_or(-1);
        let diagnostics = parse_godot_diagnostics(&format!("{stdout}\n{stderr}"));

        Ok(ScriptRunReport {
            script: script_res_path.to_string(),
            exit_code,
            stdout,
            stderr,
            diagnostics,
        })
    }

    /// Validates one GDScript file or all `.gd` scripts in a project inside the
    /// project's full autoload context via a headless `SceneTree` validator script.
    pub async fn validate_script(
        &self,
        godot_exe: &Path,
        project_path: &Path,
        script_res_path: Option<&str>,
        include_addons: bool,
        timeout_secs: u64,
    ) -> Result<ScriptValidationReport, String> {
        let scripts: Vec<String> = match script_res_path {
            Some(single) => vec![single.to_string()],
            None => {
                let mut found = Vec::new();
                let walker = WalkDir::new(project_path).into_iter().filter_entry(|e| {
                    if e.depth() == 0 || !e.file_type().is_dir() {
                        return true;
                    }
                    let name = e.file_name().to_string_lossy();
                    if name.starts_with('.') {
                        return false;
                    }
                    if !include_addons && name == "addons" {
                        return false;
                    }
                    true
                });

                for entry in walker.flatten() {
                    if entry.file_type().is_file()
                        && entry.path().extension().and_then(|s| s.to_str()) == Some("gd")
                        && let Ok(rel) = entry.path().strip_prefix(project_path)
                        && let Ok(res) = to_res_path(&rel.to_string_lossy())
                    {
                        found.push(res);
                    }
                }
                found.sort();
                found
            }
        };

        if scripts.is_empty() {
            return Ok(ScriptValidationReport {
                all_valid: true,
                checked_count: 0,
                failed_count: 0,
                results: Vec::new(),
            });
        }

        let validator_path = self.ensure_validator_script().await?;
        let temp_dir = TempDir::new()
            .map_err(|e| format!("Failed to create temporary validation directory: {e}"))?;
        let input_file = normalize_host_path(temp_dir.path().join("input.json"));
        let output_file = normalize_host_path(temp_dir.path().join("output.json"));

        let input_bytes = serde_json::to_vec_pretty(&json!({ "scripts": scripts }))
            .map_err(|e| format!("Failed to serialize validator input JSON: {e}"))?;
        tokio::fs::write(&input_file, input_bytes)
            .await
            .map_err(|e| format!("Failed to write validator input JSON: {e}"))?;

        let mut cmd = Command::new(godot_exe);
        cmd.arg("--headless")
            .arg("--debug")
            .arg("--ignore-error-breaks")
            .arg("--no-header")
            .arg("--path")
            .arg(project_path)
            .arg("--script")
            .arg(validator_path)
            .arg("--")
            .arg(&input_file)
            .arg(&output_file)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        let output = tokio::time::timeout(Duration::from_secs(timeout_secs), cmd.output())
            .await
            .map_err(|_| format!("validate_script timed out after {timeout_secs}s"))?
            .map_err(|e| format!("Failed to launch Godot validator: {e}"))?;

        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        let proc_exit = output.status.code().unwrap_or(-1);

        let raw_output = tokio::fs::read_to_string(&output_file).await.map_err(|_| {
            format!(
                "Godot script validator did not produce output JSON (exit code {proc_exit}).\nstdout:\n{}\nstderr:\n{}",
                stdout.trim(),
                stderr.trim()
            )
        })?;

        let parsed: ValidatorScriptOutput = serde_json::from_str(&raw_output).map_err(|e| {
            format!(
                "Failed to parse validator output JSON: {e}\nRaw: {raw_output}\nstderr:\n{}",
                stderr.trim()
            )
        })?;

        let mut entry_map: HashMap<String, ValidatorScriptEntry> = parsed
            .results
            .into_iter()
            .map(|entry| (entry.script.clone(), entry))
            .collect();
        let per_script_stderr = split_validator_stderr(&stderr);

        let mut results = Vec::with_capacity(scripts.len());
        let mut failed_count = 0usize;

        for script in scripts {
            let script_stderr = per_script_stderr.get(&script).cloned().unwrap_or_default();
            let mut diagnostics = parse_godot_diagnostics(&script_stderr);

            let (loaded, can_instantiate, is_abstract, load_error) = match entry_map.remove(&script) {
                Some(entry) => (
                    entry.loaded,
                    entry.can_instantiate,
                    entry.is_abstract,
                    entry.load_error,
                ),
                None => (
                    false,
                    false,
                    false,
                    format!("Validator did not produce a result for '{script}'"),
                ),
            };

            if !load_error.is_empty() && !diagnostics.iter().any(|d| d.severity != "warning") {
                diagnostics.push(Diagnostic {
                    severity: "error".to_string(),
                    file: Some(script.clone()),
                    line: None,
                    message: load_error.clone(),
                });
            }

            let has_errors = has_script_or_parse_errors("", &script_stderr);
            let valid = !has_errors && loaded && load_error.is_empty() && (can_instantiate || is_abstract);
            let exit_code = if valid {
                0
            } else if proc_exit != 0 {
                proc_exit
            } else {
                1
            };

            if !valid {
                failed_count += 1;
            }

            results.push(SingleScriptValidation {
                script,
                valid,
                exit_code,
                diagnostics,
                raw_stderr: script_stderr.trim().to_string(),
            });
        }

        Ok(ScriptValidationReport {
            all_valid: failed_count == 0,
            checked_count: results.len(),
            failed_count,
            results,
        })
    }

    /// Runs `godot --headless --import` to import newly added textures, audio, or 3D assets.
    pub async fn import_resources(
        &self,
        godot_exe: &Path,
        project_path: &Path,
        timeout_secs: u64,
    ) -> Result<(i32, String, String, Vec<Diagnostic>), String> {
        let mut cmd = Command::new(godot_exe);
        cmd.arg("--headless")
            .arg("--no-header")
            .arg("--path")
            .arg(project_path)
            .arg("--import")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        let output = tokio::time::timeout(Duration::from_secs(timeout_secs), cmd.output())
            .await
            .map_err(|_| format!("import_resources timed out after {timeout_secs}s"))?
            .map_err(|e| format!("Failed to run Godot --import: {e}"))?;

        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        let exit_code = output.status.code().unwrap_or(-1);
        let diagnostics = parse_godot_diagnostics(&format!("{stdout}\n{stderr}"));

        Ok((exit_code, stdout, stderr, diagnostics))
    }

    /// Renders a project or specific scene for `wait_frames` frames using Godot's
    /// `--write-movie` PNG mode and returns the final frame as PNG bytes.
    pub async fn capture_scene_screenshot(
        &self,
        godot_exe: &Path,
        project_path: &Path,
        options: ScreenshotOptions,
    ) -> Result<ScreenshotResult, String> {
        let temp_dir = TempDir::new()
            .map_err(|e| format!("Failed to create temporary screenshot directory: {e}"))?;
        let movie_base = normalize_host_path(temp_dir.path().join("frame.png"));
        let resolution = format!("{}x{}", options.width.max(64), options.height.max(64));
        let fps = options.fps.clamp(1, 120);
        let frames = options.wait_frames.clamp(1, 600);

        let mut cmd = Command::new(godot_exe);
        cmd.arg("--no-header")
            .arg("--path")
            .arg(project_path)
            .arg("--windowed")
            .arg("--resolution")
            .arg(&resolution)
            .arg("--audio-driver")
            .arg("Dummy")
            .arg("--write-movie")
            .arg(&movie_base)
            .arg("--fixed-fps")
            .arg(fps.to_string())
            .arg("--quit-after")
            .arg(frames.to_string());

        if let Some(scene) = &options.scene {
            cmd.arg("--scene").arg(scene);
        }
        if options.debug_collisions {
            cmd.arg("--debug-collisions");
        }
        if options.debug_navigation {
            cmd.arg("--debug-navigation");
        }

        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        let output = tokio::time::timeout(Duration::from_secs(options.timeout_secs), cmd.output())
            .await
            .map_err(|_| {
                format!(
                    "capture_scene_screenshot timed out after {}s",
                    options.timeout_secs
                )
            })?
            .map_err(|e| format!("Failed to launch Godot for screenshot capture: {e}"))?;

        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();

        let mut png_files: Vec<PathBuf> = std::fs::read_dir(temp_dir.path())
            .map_err(|e| format!("Failed to inspect screenshot output directory: {e}"))?
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.is_file()
                    && p.extension()
                        .and_then(|ext| ext.to_str())
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("png"))
            })
            .collect();
        png_files.sort();

        let Some(final_frame) = png_files.last().cloned() else {
            return Err(format!(
                "Godot did not write any PNG frames (exit code {:?}). Make sure the scene can start cleanly.\nstdout:\n{}\nstderr:\n{}",
                output.status.code(),
                stdout.trim(),
                stderr.trim()
            ));
        };

        let png_bytes = tokio::fs::read(&final_frame)
            .await
            .map_err(|e| format!("Failed to read captured PNG frame: {e}"))?;

        let mut saved_path = None;
        if let Some(dest) = options.save_to_path {
            if let Some(parent) = dest.parent()
                && !parent.as_os_str().is_empty()
            {
                tokio::fs::create_dir_all(parent)
                    .await
                    .map_err(|e| format!("Failed to create directory for screenshot: {e}"))?;
            }
            tokio::fs::write(&dest, &png_bytes)
                .await
                .map_err(|e| format!("Failed to save screenshot to {}: {e}", dest.display()))?;
            saved_path = Some(dest);
        }

        Ok(ScreenshotResult {
            png_bytes,
            frame_count: png_files.len(),
            saved_path,
            stdout,
            stderr,
        })
    }

    /// Records a project or specific scene for a fixed number of frames using Godot's
    /// `--write-movie` Movie Maker mode and writes the output to `options.output_path`.
    ///
    /// When `width`/`height`, `video_quality`, or `.ogv` audio minimization are requested,
    /// temporarily merges those overrides into `<project_dir>/override.cfg` (serialized via
    /// `override_cfg_lock` and always restored/removed via an RAII drop guard) because
    /// Godot 4's MovieWriter reads `display/window/size/window_width_override` and
    /// `editor/movie_writer/*` from ProjectSettings rather than `--resolution`.
    pub async fn record_scene_movie(
        &self,
        godot_exe: &Path,
        project_path: &Path,
        options: MovieRecordOptions,
    ) -> Result<MovieRecordResult, String> {
        let output_abs = if options.output_path.is_absolute() {
            normalize_host_path(options.output_path.clone())
        } else {
            let cwd = std::env::current_dir()
                .map_err(|e| format!("Failed to resolve current working directory: {e}"))?;
            normalize_host_path(cwd.join(&options.output_path))
        };

        if let Some(parent) = output_abs.parent()
            && !parent.as_os_str().is_empty()
        {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|e| format!("Failed to create output directory {}: {e}", parent.display()))?;
        }

        let fps = options.fps.clamp(1, 120);
        let frames = options.frames.clamp(1, 36_000);

        let mut cfg_updates: Vec<(&str, &str, String)> = Vec::new();
        if let (Some(w), Some(h)) = (options.width, options.height) {
            let w_clamped = w.clamp(64, 7680);
            let h_clamped = h.clamp(64, 4320);
            cfg_updates.push(("display", "window/size/window_width_override", w_clamped.to_string()));
            cfg_updates.push(("display", "window/size/window_height_override", h_clamped.to_string()));
        }
        if let Some(q) = options.video_quality {
            let q_clamped = q.clamp(0.0, 1.0);
            cfg_updates.push(("editor", "movie_writer/video_quality", format!("{q_clamped:.3}")));
        }
        if options.disable_audio && options.format == MovieFormat::Ogv {
            cfg_updates.push(("editor", "movie_writer/ogv/audio_quality", "0.0".to_string()));
        }

        let _override_lock = if !cfg_updates.is_empty() {
            Some(self.override_cfg_lock.lock().await)
        } else {
            None
        };

        let _override_guard = if !cfg_updates.is_empty() {
            let cfg_path = project_path.join("override.cfg");
            let original = match std::fs::read(&cfg_path) {
                Ok(bytes) => Some(bytes),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                Err(e) => {
                    return Err(format!(
                        "Failed to read existing override.cfg at {}: {e}",
                        cfg_path.display()
                    ));
                }
            };
            let existing_text = original
                .as_deref()
                .map(|b| String::from_utf8_lossy(b).into_owned())
                .unwrap_or_default();
            let merged = merge_godot_cfg(&existing_text, &cfg_updates);
            std::fs::write(&cfg_path, merged.as_bytes()).map_err(|e| {
                format!(
                    "Failed to write temporary override.cfg at {}: {e}",
                    cfg_path.display()
                )
            })?;
            Some(OverrideCfgGuard {
                path: cfg_path,
                original,
            })
        } else {
            None
        };

        let mut cmd = Command::new(godot_exe);
        cmd.arg("--no-header")
            .arg("--path")
            .arg(project_path)
            .arg("--windowed");

        if let (Some(w), Some(h)) = (options.width, options.height) {
            let resolution = format!("{}x{}", w.clamp(64, 7680), h.clamp(64, 4320));
            cmd.arg("--resolution").arg(resolution);
        }

        if options.disable_audio {
            cmd.arg("--audio-driver")
                .arg("Dummy")
                .arg("--debug-mute-audio");
        }
        if options.disable_vsync {
            cmd.arg("--disable-vsync");
        }

        cmd.arg("--write-movie")
            .arg(&output_abs)
            .arg("--fixed-fps")
            .arg(fps.to_string())
            .arg("--quit-after")
            .arg(frames.to_string());

        if let Some(scene) = &options.scene {
            cmd.arg("--scene").arg(scene);
        }
        if options.debug_collisions {
            cmd.arg("--debug-collisions");
        }
        if options.debug_navigation {
            cmd.arg("--debug-navigation");
        }

        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        let output = tokio::time::timeout(Duration::from_secs(options.timeout_secs), cmd.output())
            .await
            .map_err(|_| {
                format!(
                    "record_scene_movie timed out after {}s",
                    options.timeout_secs
                )
            })?
            .map_err(|e| format!("Failed to launch Godot for movie recording: {e}"))?;

        drop(_override_guard);
        drop(_override_lock);

        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        let combined = format!("{stdout}\n{stderr}");
        let diagnostics = parse_godot_diagnostics(&combined);

        let (recorded_width, recorded_height) = match parse_movie_resolution(&stdout) {
            Some((w, h)) => (Some(w), Some(h)),
            None => (None, None),
        };
        let parsed_frames = parse_movie_frames_rendered(&stdout);

        let (file_size_bytes, frames_rendered, frame_files_count, first_frame_path, last_frame_path, audio_note) =
            match options.format {
                MovieFormat::PngSequence => {
                    let parent = output_abs
                        .parent()
                        .ok_or_else(|| "Invalid PNG output path (missing parent directory)".to_string())?;
                    let stem = output_abs
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .ok_or_else(|| "Invalid PNG output path (missing file stem)".to_string())?;

                    if options.disable_audio {
                        let wav_path = parent.join(format!("{stem}.wav"));
                        let _ = tokio::fs::remove_file(&wav_path).await;
                    }

                    let mut png_files: Vec<PathBuf> = std::fs::read_dir(parent)
                        .map_err(|e| format!("Failed to inspect PNG output directory: {e}"))?
                        .flatten()
                        .map(|e| e.path())
                        .filter(|p| {
                            if !p.is_file() {
                                return false;
                            }
                            let is_png = p
                                .extension()
                                .and_then(|ext| ext.to_str())
                                .is_some_and(|ext| ext.eq_ignore_ascii_case("png"));
                            if !is_png {
                                return false;
                            }
                            p.file_stem()
                                .and_then(|s| s.to_str())
                                .is_some_and(|s| {
                                    s.strip_prefix(stem)
                                        .is_some_and(|rest| !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()))
                                })
                        })
                        .collect();
                    png_files.sort();

                    if png_files.is_empty() {
                        return Err(format!(
                            "Godot did not write any PNG frames at {} (exit code {:?}).\nstdout:\n{}\nstderr:\n{}",
                            output_abs.display(),
                            output.status.code(),
                            stdout.trim(),
                            stderr.trim()
                        ));
                    }

                    let total_bytes: u64 = png_files
                        .iter()
                        .filter_map(|p| std::fs::metadata(p).ok().map(|m| m.len()))
                        .sum();
                    let count = png_files.len();
                    let first = png_files.first().map(|p| p.display().to_string());
                    let last = png_files.last().map(|p| p.display().to_string());
                    let note = if options.disable_audio {
                        Some("Audio muted and sidecar .wav file removed.".to_string())
                    } else {
                        Some(format!(
                            "Audio saved alongside PNG frames at {}.",
                            parent.join(format!("{stem}.wav")).display()
                        ))
                    };
                    (
                        total_bytes,
                        parsed_frames.unwrap_or(count as u32),
                        Some(count),
                        first,
                        last,
                        note,
                    )
                }
                MovieFormat::Ogv | MovieFormat::Avi => {
                    let meta = tokio::fs::metadata(&output_abs).await.map_err(|_| {
                        format!(
                            "Godot did not write movie file at {} (exit code {:?}). Make sure the scene starts cleanly and your Godot build supports '{}'.\nstdout:\n{}\nstderr:\n{}",
                            output_abs.display(),
                            output.status.code(),
                            options.format.as_str(),
                            stdout.trim(),
                            stderr.trim()
                        )
                    })?;
                    if meta.len() == 0 {
                        return Err(format!(
                            "Godot created an empty movie file at {} (exit code {:?}).\nstdout:\n{}\nstderr:\n{}",
                            output_abs.display(),
                            output.status.code(),
                            stdout.trim(),
                            stderr.trim()
                        ));
                    }
                    let note = if options.disable_audio {
                        match options.format {
                            MovieFormat::Ogv => Some(
                                "Audio muted (--audio-driver Dummy --debug-mute-audio) with ogv audio_quality=0.0; Godot's MovieWriter still writes a minimal silent Vorbis track."
                                    .to_string(),
                            ),
                            MovieFormat::Avi => Some(
                                "Audio muted (--audio-driver Dummy --debug-mute-audio); Godot's AVI writer still embeds an uncompressed silent PCM audio track (use .ogv for minimal file size)."
                                    .to_string(),
                            ),
                            MovieFormat::PngSequence => None,
                        }
                    } else {
                        None
                    };
                    (
                        meta.len(),
                        parsed_frames.unwrap_or(frames),
                        None,
                        None,
                        None,
                        note,
                    )
                }
            };

        Ok(MovieRecordResult {
            recorded: true,
            output_path: output_abs.display().to_string(),
            format: options.format,
            scene: options.scene,
            requested_fps: fps,
            requested_frames: frames,
            recorded_width,
            recorded_height,
            frames_rendered,
            duration_secs: (frames_rendered as f64) / (fps as f64),
            file_size_bytes,
            frame_files_count,
            first_frame_path,
            last_frame_path,
            audio_disabled: options.disable_audio,
            audio_note,
            diagnostics,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_parse_and_script_errors_even_on_zero_exit() {
        let stderr = "SCRIPT ERROR: Parse Error: Unexpected \"Identifier\" in class body.\n          at: GDScript::reload (res://scripts/bad.gd:4)";
        assert!(has_script_or_parse_errors("", stderr));
        let diags = parse_godot_diagnostics(stderr);
        assert_eq!(diags.len(), 1);
        assert_eq!(diags[0].severity, "parse_error");
        assert_eq!(diags[0].file.as_deref(), Some("res://scripts/bad.gd"));
        assert_eq!(diags[0].line, Some(4));
    }

    #[test]
    fn clean_output_reports_no_errors() {
        assert!(!has_script_or_parse_errors("Loaded ok\n", ""));
        assert!(parse_godot_diagnostics("Loaded ok\n").is_empty());
    }

    #[test]
    fn detects_compile_error_and_ignores_warnings() {
        let compile_err = "SCRIPT ERROR: Compile Error: Identifier not found: GameState\n   at: GDScript::reload (res://scripts/a.gd:3)";
        assert!(has_script_or_parse_errors("", compile_err));

        let bare_compile_err = "Compile Error: Something broke";
        assert!(has_script_or_parse_errors("", bare_compile_err));
        let ce_diags = parse_godot_diagnostics(bare_compile_err);
        assert_eq!(ce_diags.len(), 1);
        assert_eq!(ce_diags[0].severity, "compile_error");

        let warning_only = "WARNING: The local variable \"unused\" is declared but never used.\n   at: GDScript::reload (res://scripts/w.gd:5)";
        assert!(!has_script_or_parse_errors("", warning_only));
        let diags = parse_godot_diagnostics(warning_only);
        assert_eq!(diags.len(), 1);
        assert_eq!(diags[0].severity, "warning");
        assert_eq!(diags[0].file.as_deref(), Some("res://scripts/w.gd"));
        assert_eq!(diags[0].line, Some(5));
    }

    #[test]
    fn splits_validator_stderr_by_markers_and_ignores_noise() {
        let stderr = concat!(
            "WARNING: Autoload pre-init noise\n",
            "@@MCP_VALIDATE_BEGIN@@res://scripts/ok.gd\n",
            "@@MCP_VALIDATE_END@@res://scripts/ok.gd\n",
            "@@MCP_VALIDATE_BEGIN@@res://scripts/bad.gd\n",
            "SCRIPT ERROR: Parse Error: Unexpected token.\n",
            "   at: GDScript::reload (res://scripts/bad.gd:2)\n",
            "@@MCP_VALIDATE_END@@res://scripts/bad.gd\n",
            "ERROR: Trailing shutdown noise\n",
        );

        let split = split_validator_stderr(stderr);
        assert_eq!(split.get("res://scripts/ok.gd").map(String::as_str), None);
        let bad = split.get("res://scripts/bad.gd").expect("bad.gd stderr");
        assert!(bad.contains("Parse Error:"));
        assert!(!bad.contains("Autoload pre-init noise"));
        assert!(!bad.contains("Trailing shutdown noise"));
    }

    #[test]
    fn movie_format_validates_extensions() {
        assert_eq!(
            MovieFormat::from_output_path(Path::new("out/clip.ogv")).unwrap(),
            MovieFormat::Ogv
        );
        assert_eq!(
            MovieFormat::from_output_path(Path::new("out/clip.AVI")).unwrap(),
            MovieFormat::Avi
        );
        assert_eq!(
            MovieFormat::from_output_path(Path::new("out/frame.png")).unwrap(),
            MovieFormat::PngSequence
        );
        assert!(MovieFormat::from_output_path(Path::new("out/clip.mp4")).is_err());
        assert!(MovieFormat::from_output_path(Path::new("out/clip")).is_err());
    }

    #[test]
    fn merge_godot_cfg_preserves_existing_and_updates_keys() {
        let existing = "\u{feff}[display]\nwindow/stretch/mode=\"canvas_items\"\nwindow/size/window_width_override=1280\n";
        let merged = merge_godot_cfg(
            existing,
            &[
                ("display", "window/size/window_width_override", "640".to_string()),
                ("display", "window/size/window_height_override", "360".to_string()),
                ("editor", "movie_writer/ogv/audio_quality", "0.0".to_string()),
            ],
        );
        assert!(!merged.starts_with('\u{feff}'));
        assert!(merged.contains("window/stretch/mode=\"canvas_items\""));
        assert!(merged.contains("window/size/window_width_override=640"));
        assert!(!merged.contains("window_width_override=1280"));
        assert!(merged.contains("window/size/window_height_override=360"));
        assert!(merged.contains("[editor]\nmovie_writer/ogv/audio_quality=0.0"));
    }

    #[test]
    fn parses_movie_maker_stdout_resolution_and_frames() {
        let stdout = "Movie Maker mode enabled, recording movie in 480×270 @ 15 FPS...\nDone recording movie at path: out.ogv\n30 frames at 15 FPS (movie length: 00:00:02:00), recorded in 00:00:00 (200% of real-time speed).\n";
        assert_eq!(parse_movie_resolution(stdout), Some((480, 270)));
        assert_eq!(parse_movie_frames_rendered(stdout), Some(30));
    }
}
