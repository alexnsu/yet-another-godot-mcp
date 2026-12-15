use std::{
    collections::{BTreeMap, HashMap},
    path::Path,
};

use serde::Serialize;
use walkdir::WalkDir;

use crate::validation::normalize_host_path;

const MAX_LISTED_FILES_PER_CATEGORY: usize = 200;

/// Lightweight summary returned by `list_projects`.
#[derive(Debug, Clone, Serialize)]
pub struct ProjectSummary {
    pub name: String,
    pub path: String,
    pub features: Vec<String>,
}

/// Parsed configuration extracted from `project.godot`.
#[derive(Debug, Clone, Default, Serialize)]
pub struct ProjectMetadata {
    pub name: String,
    pub description: Option<String>,
    pub main_scene: Option<String>,
    pub features: Vec<String>,
    pub rendering_method: Option<String>,
    pub viewport_width: Option<u32>,
    pub viewport_height: Option<u32>,
    pub autoloads: BTreeMap<String, String>,
    pub input_actions: Vec<String>,
    pub enabled_plugins: Vec<String>,
}

/// Asset and source file inventory categorized by Godot file type.
#[derive(Debug, Clone, Default, Serialize)]
pub struct ProjectAssets {
    pub total_files: usize,
    pub counts: HashMap<String, usize>,
    pub scenes: Vec<String>,
    pub scripts: Vec<String>,
    pub shaders: Vec<String>,
    pub resources: Vec<String>,
    pub textures: Vec<String>,
    pub audio: Vec<String>,
    pub models_3d: Vec<String>,
    pub addons: Vec<String>,
    pub truncated_categories: Vec<String>,
}

/// Complete inspection report returned by `get_project_info`.
#[derive(Debug, Clone, Serialize)]
pub struct ProjectInfo {
    pub project_path: String,
    pub metadata: ProjectMetadata,
    pub assets: ProjectAssets,
}

fn unquote_godot_string(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.len() >= 2 && trimmed.starts_with('"') && trimmed.ends_with('"') {
        trimmed[1..trimmed.len() - 1]
            .replace(r#"\""#, "\"")
            .replace(r"\\", r"\")
    } else {
        trimmed.to_string()
    }
}

fn parse_packed_string_array(raw: &str) -> Vec<String> {
    let trimmed = raw.trim();
    let Some(inner) = trimmed
        .strip_prefix("PackedStringArray(")
        .and_then(|s| s.strip_suffix(')'))
    else {
        return Vec::new();
    };

    let mut out = Vec::new();
    for part in inner.split(',') {
        let item = unquote_godot_string(part);
        if !item.is_empty() {
            out.push(item);
        }
    }
    out
}

/// Parses key metadata from a Godot 4 `project.godot` file without needing to spawn the engine.
pub fn parse_project_godot(project_dir: &Path) -> Result<ProjectMetadata, String> {
    let file_path = project_dir.join("project.godot");
    let content = std::fs::read_to_string(&file_path)
        .map_err(|e| format!("Failed to read {}: {e}", file_path.display()))?;

    let mut meta = ProjectMetadata::default();
    let mut section = String::new();
    let mut brace_depth: i32 = 0;

    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with(';') {
            continue;
        }

        if brace_depth == 0 && trimmed.starts_with('[') && trimmed.ends_with(']') {
            section = trimmed[1..trimmed.len() - 1].trim().to_string();
            continue;
        }

        if brace_depth > 0 {
            for ch in trimmed.chars() {
                match ch {
                    '{' => brace_depth += 1,
                    '}' => brace_depth -= 1,
                    _ => {}
                }
            }
            continue;
        }

        let Some((raw_key, raw_val)) = trimmed.split_once('=') else {
            continue;
        };
        let key = raw_key.trim();
        let val = raw_val.trim();

        for ch in val.chars() {
            match ch {
                '{' => brace_depth += 1,
                '}' => brace_depth -= 1,
                _ => {}
            }
        }

        match (section.as_str(), key) {
            ("application", "config/name") => meta.name = unquote_godot_string(val),
            ("application", "config/description") => {
                meta.description = Some(unquote_godot_string(val));
            }
            ("application", "run/main_scene") => meta.main_scene = Some(unquote_godot_string(val)),
            ("application", "config/features") => meta.features = parse_packed_string_array(val),
            ("rendering", "renderer/rendering_method") => {
                meta.rendering_method = Some(unquote_godot_string(val));
            }
            ("display", "window/size/viewport_width") => {
                meta.viewport_width = val.parse().ok();
            }
            ("display", "window/size/viewport_height") => {
                meta.viewport_height = val.parse().ok();
            }
            ("autoload", _) => {
                meta.autoloads
                    .insert(key.to_string(), unquote_godot_string(val));
            }
            ("input", _) => {
                meta.input_actions.push(key.to_string());
            }
            ("editor_plugins", "enabled") => {
                meta.enabled_plugins = parse_packed_string_array(val);
            }
            _ => {}
        }
    }

    if meta.name.is_empty()
        && let Some(dir_name) = project_dir.file_name().and_then(|s| s.to_str())
    {
        meta.name = dir_name.to_string();
    }

    Ok(meta)
}

fn is_ignored_dir(name: &str) -> bool {
    matches!(
        name,
        ".git" | ".godot" | ".import" | "node_modules" | "target" | ".vs"
    )
}

/// Scans `directory` for Godot projects (`project.godot`).
pub fn list_projects(
    directory: &Path,
    recursive: bool,
    max_depth: usize,
) -> Result<Vec<ProjectSummary>, String> {
    let effective_depth = if recursive { max_depth.max(1) } else { 2 };
    let mut projects = Vec::new();

    let walker = WalkDir::new(directory)
        .max_depth(effective_depth)
        .into_iter()
        .filter_entry(|e| {
            if !e.file_type().is_dir() {
                return true;
            }
            if e.depth() == 0 {
                return true;
            }
            let name = e.file_name().to_string_lossy();
            !name.starts_with('.') && !is_ignored_dir(&name)
        });

    for entry in walker.flatten() {
        if entry.file_type().is_file() && entry.file_name() == "project.godot" {
            let Some(proj_dir) = entry.path().parent() else {
                continue;
            };
            let normalized = normalize_host_path(proj_dir.to_path_buf());
            let meta = parse_project_godot(&normalized).unwrap_or_default();
            projects.push(ProjectSummary {
                name: meta.name,
                path: normalized.display().to_string(),
                features: meta.features,
            });
        }
    }

    projects.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(projects)
}

fn push_categorized(
    assets: &mut ProjectAssets,
    category: &str,
    rel_res: String,
    target_vec: impl FnOnce(&mut ProjectAssets) -> &mut Vec<String>,
) {
    *assets.counts.entry(category.to_string()).or_insert(0) += 1;
    let list = target_vec(assets);
    if list.len() < MAX_LISTED_FILES_PER_CATEGORY {
        list.push(rel_res);
    } else if !assets.truncated_categories.iter().any(|c| c == category) {
        assets.truncated_categories.push(category.to_string());
    }
}

/// Returns project configuration metadata and categorized asset/file inventory.
pub fn get_project_info(project_dir: &Path) -> Result<ProjectInfo, String> {
    let metadata = parse_project_godot(project_dir)?;
    let mut assets = ProjectAssets::default();

    let walker = WalkDir::new(project_dir).into_iter().filter_entry(|e| {
        if e.depth() == 0 || !e.file_type().is_dir() {
            return true;
        }
        let name = e.file_name().to_string_lossy();
        !is_ignored_dir(&name) && !name.starts_with('.')
    });

    for entry in walker.flatten() {
        if !entry.file_type().is_file() {
            continue;
        }
        let Ok(rel) = entry.path().strip_prefix(project_dir) else {
            continue;
        };
        let rel_unix = rel.to_string_lossy().replace('\\', "/");
        if rel_unix.ends_with(".import") || rel_unix.ends_with(".uid") {
            continue;
        }
        assets.total_files += 1;

        if rel_unix.starts_with("addons/") && rel_unix.ends_with("/plugin.cfg") {
            let addon_name = rel_unix
                .trim_start_matches("addons/")
                .trim_end_matches("/plugin.cfg")
                .to_string();
            assets.addons.push(addon_name);
        }

        let ext = entry
            .path()
            .extension()
            .and_then(|s| s.to_str())
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_default();

        let res_path = format!("res://{rel_unix}");
        match ext.as_str() {
            "tscn" | "scn" => push_categorized(&mut assets, "scenes", res_path, |a| &mut a.scenes),
            "gd" | "cs" => push_categorized(&mut assets, "scripts", res_path, |a| &mut a.scripts),
            "gdshader" | "shader" | "gdshaderinc" => {
                push_categorized(&mut assets, "shaders", res_path, |a| &mut a.shaders);
            }
            "tres" | "res" => {
                push_categorized(&mut assets, "resources", res_path, |a| &mut a.resources);
            }
            "png" | "jpg" | "jpeg" | "webp" | "svg" | "bmp" | "tga" => {
                push_categorized(&mut assets, "textures", res_path, |a| &mut a.textures);
            }
            "wav" | "ogg" | "mp3" => {
                push_categorized(&mut assets, "audio", res_path, |a| &mut a.audio);
            }
            "glb" | "gltf" | "obj" | "fbx" | "dae" | "blend" => {
                push_categorized(&mut assets, "models_3d", res_path, |a| &mut a.models_3d);
            }
            _ => {}
        }
    }

    Ok(ProjectInfo {
        project_path: normalize_host_path(project_dir.to_path_buf())
            .display()
            .to_string(),
        metadata,
        assets,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn parses_project_godot_sections() {
        let dir = TempDir::new().unwrap();
        std::fs::write(
            dir.path().join("project.godot"),
            r#"
config_version=5

[application]

config/name="Space Shooter"
config/description="Retro arcade shooter"
run/main_scene="res://scenes/main.tscn"
config/features=PackedStringArray("4.7", "Forward Plus")

[autoload]

AudioManager="*res://autoload/audio.gd"

[display]

window/size/viewport_width=1280
window/size/viewport_height=720

[editor_plugins]

enabled=PackedStringArray("res://addons/godot_mcp_bridge/plugin.cfg")

[input]

jump={
"deadzone": 0.5,
"events": []
}
shoot={
"deadzone": 0.2,
"events": []
}

[rendering]

renderer/rendering_method="forward_plus"
"#,
        )
        .unwrap();

        let meta = parse_project_godot(dir.path()).unwrap();
        assert_eq!(meta.name, "Space Shooter");
        assert_eq!(meta.description.as_deref(), Some("Retro arcade shooter"));
        assert_eq!(meta.main_scene.as_deref(), Some("res://scenes/main.tscn"));
        assert_eq!(meta.features, vec!["4.7", "Forward Plus"]);
        assert_eq!(meta.rendering_method.as_deref(), Some("forward_plus"));
        assert_eq!(meta.viewport_width, Some(1280));
        assert_eq!(meta.viewport_height, Some(720));
        assert_eq!(
            meta.autoloads.get("AudioManager").map(String::as_str),
            Some("*res://autoload/audio.gd")
        );
        assert_eq!(meta.input_actions, vec!["jump", "shoot"]);
        assert_eq!(
            meta.enabled_plugins,
            vec!["res://addons/godot_mcp_bridge/plugin.cfg"]
        );
    }
}
