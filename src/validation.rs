use std::path::{Component, Path, PathBuf};

use thiserror::Error;

/// Errors returned when validating user- or agent-supplied paths and identifiers.
#[derive(Debug, Error)]
pub enum ValidationError {
    #[error("path cannot be empty")]
    EmptyPath,
    #[error("path contains illegal null byte")]
    NullByte,
    #[error("path cannot contain parent traversal ('..'): {0}")]
    PathTraversal(String),
    #[error("relative project path cannot be absolute or contain a drive/scheme prefix: {0}")]
    InvalidRelativePath(String),
    #[error("directory does not exist: {0}")]
    DirectoryNotFound(String),
    #[error("not a valid Godot project (missing project.godot): {0}")]
    NotAGodotProject(String),
    #[error("invalid Godot class name '{0}'; expected an identifier like 'Node2D' or 'Player'")]
    InvalidClassName(String),
    #[error("invalid identifier '{0}'")]
    InvalidIdentifier(String),
}

/// Strips the Windows verbatim `\\?\` prefix if present so external tools like
/// Godot receive standard drive-letter paths.
pub fn normalize_host_path(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        let raw = path.to_string_lossy();
        if let Some(stripped) = raw.strip_prefix(r"\\?\UNC\") {
            return PathBuf::from(format!(r"\\{stripped}"));
        }
        if let Some(stripped) = raw.strip_prefix(r"\\?\") {
            return PathBuf::from(stripped);
        }
    }
    path
}

fn has_parent_traversal(raw: &str) -> bool {
    if raw.split(['/', '\\']).any(|seg| seg == "..") {
        return true;
    }
    Path::new(raw)
        .components()
        .any(|c| matches!(c, Component::ParentDir))
}

/// Validates that `dir_path` points to an existing directory without `..` traversal.
pub fn validate_directory(dir_path: &str) -> Result<PathBuf, ValidationError> {
    let trimmed = dir_path.trim();
    if trimmed.is_empty() {
        return Err(ValidationError::EmptyPath);
    }
    if trimmed.contains('\0') {
        return Err(ValidationError::NullByte);
    }
    if has_parent_traversal(trimmed) {
        return Err(ValidationError::PathTraversal(trimmed.to_string()));
    }

    let path = Path::new(trimmed);
    if !path.is_dir() {
        return Err(ValidationError::DirectoryNotFound(trimmed.to_string()));
    }

    let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    Ok(normalize_host_path(canonical))
}

/// Validates that `project_path` is an existing directory containing `project.godot`.
pub fn validate_project_dir(project_path: &str) -> Result<PathBuf, ValidationError> {
    let dir = validate_directory(project_path)?;
    if !dir.join("project.godot").is_file() {
        return Err(ValidationError::NotAGodotProject(dir.display().to_string()));
    }
    Ok(dir)
}

/// Validates and normalizes a project-relative path (accepting optional `res://` prefix)
/// and returns a clean `/` separated relative path (e.g., `scenes/main.tscn`).
pub fn validate_relative_path(rel_path: &str) -> Result<String, ValidationError> {
    let trimmed = rel_path.trim();
    if trimmed.is_empty() {
        return Err(ValidationError::EmptyPath);
    }
    if trimmed.contains('\0') {
        return Err(ValidationError::NullByte);
    }

    let without_scheme = if let Some(rest) = trimmed.strip_prefix("res://") {
        rest
    } else if trimmed.contains("://") {
        return Err(ValidationError::InvalidRelativePath(trimmed.to_string()));
    } else {
        trimmed
    };

    let normalized = without_scheme.replace('\\', "/");
    let stripped = normalized.trim_start_matches('/');

    // Reject Windows drive letters or absolute roots (e.g. C:/foo or C:foo)
    let bytes = stripped.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Err(ValidationError::InvalidRelativePath(trimmed.to_string()));
    }
    if stripped.contains(':') {
        return Err(ValidationError::InvalidRelativePath(trimmed.to_string()));
    }

    let mut clean_segments = Vec::new();
    for segment in stripped.split('/') {
        if segment.is_empty() || segment == "." {
            continue;
        }
        if segment == ".." {
            return Err(ValidationError::PathTraversal(trimmed.to_string()));
        }
        clean_segments.push(segment);
    }

    if clean_segments.is_empty() {
        return Err(ValidationError::EmptyPath);
    }

    Ok(clean_segments.join("/"))
}

/// Validates a project-relative path and returns it with the `res://` prefix.
pub fn to_res_path(rel_path: &str) -> Result<String, ValidationError> {
    let clean = validate_relative_path(rel_path)?;
    Ok(format!("res://{clean}"))
}

/// Validates a Godot built-in or `class_name` identifier.
pub fn validate_class_name(name: &str) -> Result<&str, ValidationError> {
    let trimmed = name.trim();
    let mut chars = trimmed.chars();
    let Some(first) = chars.next() else {
        return Err(ValidationError::InvalidClassName(name.to_string()));
    };
    if !(first.is_ascii_alphabetic() || first == '_') {
        return Err(ValidationError::InvalidClassName(name.to_string()));
    }
    if !chars.all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return Err(ValidationError::InvalidClassName(name.to_string()));
    }
    Ok(trimmed)
}

/// Validates an arbitrary non-empty identifier (such as an input action or session ID).
pub fn validate_non_empty<'a>(value: &'a str, label: &str) -> Result<&'a str, ValidationError> {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return Err(ValidationError::InvalidIdentifier(label.to_string()));
    }
    Ok(trimmed)
}

/// Validates an optional destination file path on the host filesystem (e.g. screenshot save path).
pub fn validate_output_file_path(path: &str) -> Result<PathBuf, ValidationError> {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return Err(ValidationError::EmptyPath);
    }
    if trimmed.contains('\0') {
        return Err(ValidationError::NullByte);
    }
    if has_parent_traversal(trimmed) {
        return Err(ValidationError::PathTraversal(trimmed.to_string()));
    }
    Ok(PathBuf::from(trimmed))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_path_normalizes_res_and_backslashes() {
        assert_eq!(
            validate_relative_path(r"res://scenes\player\hero.tscn").unwrap(),
            "scenes/player/hero.tscn"
        );
        assert_eq!(
            to_res_path("scripts/main.gd").unwrap(),
            "res://scripts/main.gd"
        );
        assert_eq!(to_res_path("./ui/hud.tscn").unwrap(), "res://ui/hud.tscn");
    }

    #[test]
    fn relative_path_rejects_traversal_and_absolute() {
        assert!(validate_relative_path("../secret.tscn").is_err());
        assert!(validate_relative_path("scenes/../../secret.tscn").is_err());
        assert!(validate_relative_path(r"C:\Projects\main.tscn").is_err());
        assert!(validate_relative_path("user://save.dat").is_err());
        assert!(validate_relative_path("").is_err());
    }

    #[test]
    fn class_name_validation_rejects_paths() {
        assert_eq!(
            validate_class_name("CharacterBody2D").unwrap(),
            "CharacterBody2D"
        );
        assert_eq!(validate_class_name("_MyNode_2").unwrap(), "_MyNode_2");
        assert!(validate_class_name("res://evil.gd").is_err());
        assert!(validate_class_name("Node2D.gd").is_err());
        assert!(validate_class_name("2DNode").is_err());
        assert!(validate_class_name("").is_err());
    }
}
