use std::path::{Component, Path, PathBuf};

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum PathError {
    #[error("path traversal attempt detected")]
    PathTraversal,
    #[error("invalid path characters")]
    InvalidPath,
    #[error("path exceeds maximum length")]
    PathTooLong,
}

pub fn normalize_path(input: &str) -> String {
    let mut segments = Vec::new();
    for segment in input.split('/') {
        match segment {
            "" | "." => {}
            ".." => return String::new(),
            value => segments.push(value),
        }
    }
    let normalized = segments.join("/");
    if normalized.contains("..") {
        String::new()
    } else {
        normalized
    }
}

pub fn validate_path_segment(segment: &str) -> Result<(), PathError> {
    if segment.is_empty() {
        return Err(PathError::InvalidPath);
    }
    if segment.len() > 64 {
        return Err(PathError::PathTooLong);
    }
    if segment == "." || segment == ".." {
        return Err(PathError::PathTraversal);
    }
    if !segment.bytes().all(|byte| {
        byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_' || byte == b'-'
    }) {
        return Err(PathError::InvalidPath);
    }
    Ok(())
}

pub fn validate_path(input: &str) -> Result<(), PathError> {
    if input.len() > 2048 {
        return Err(PathError::PathTooLong);
    }
    if input.contains("..") {
        return Err(PathError::PathTraversal);
    }
    for segment in input.trim_matches('/').split('/') {
        if !segment.is_empty() {
            validate_path_segment(segment)?;
        }
    }
    Ok(())
}

pub fn safe_path(input: &str) -> Result<String, PathError> {
    validate_path(input)?;
    Ok(normalize_path(input))
}

pub fn safe_resource_path(input: &str) -> Result<String, PathError> {
    if input.len() > 2048 {
        return Err(PathError::PathTooLong);
    }
    if input.contains("..") || input.contains('\\') {
        return Err(PathError::PathTraversal);
    }
    let mut kept = Vec::new();
    for segment in input.trim_matches('/').split('/') {
        if segment.is_empty() {
            continue;
        }
        let mut chars = segment.chars();
        let starts_alphanumeric = chars
            .next()
            .is_some_and(|character| character.is_ascii_alphanumeric());
        let rest_valid = chars.all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '.' | '_' | '-')
        });
        if segment.len() > 255 || !starts_alphanumeric || !rest_valid {
            return Err(PathError::InvalidPath);
        }
        kept.push(segment);
    }
    if kept.is_empty() {
        return Err(PathError::InvalidPath);
    }
    Ok(kept.join("/"))
}

pub fn safe_dir_path(input: &str) -> anyhow::Result<PathBuf> {
    if input.is_empty() || input.chars().any(char::is_control) {
        anyhow::bail!("invalid characters");
    }
    let path = Path::new(input);
    if path
        .components()
        .any(|component| matches!(component, Component::ParentDir))
    {
        anyhow::bail!("path traversal");
    }
    Ok(path.components().collect())
}

pub fn safe_file_path(base_dir: &Path, resource_path: &str) -> Result<PathBuf, PathError> {
    let safe = safe_resource_path(resource_path)?;
    let full_path = base_dir.join(safe);
    let absolute_path = full_path
        .canonicalize()
        .map_err(|_| PathError::InvalidPath)?;
    let absolute_base = base_dir
        .canonicalize()
        .map_err(|_| PathError::InvalidPath)?;
    if !absolute_path.starts_with(absolute_base) {
        return Err(PathError::PathTraversal);
    }
    Ok(absolute_path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_duplicate_slashes_and_rejects_traversal() {
        assert_eq!(normalize_path("///a//b///"), "a/b");
        assert_eq!(safe_path("/my//admin/").unwrap(), "my/admin");
        assert_eq!(
            safe_path("/server/admin/../secret"),
            Err(PathError::PathTraversal)
        );
        assert_eq!(safe_path("/Admin"), Err(PathError::InvalidPath));
    }

    #[test]
    fn resource_paths_keep_dots_and_reject_traversal() {
        assert_eq!(
            safe_resource_path("/static/css/main.css").unwrap(),
            "static/css/main.css"
        );
        assert_eq!(
            safe_resource_path("../secrets.yml"),
            Err(PathError::PathTraversal)
        );
        assert_eq!(
            safe_resource_path("folder\\file"),
            Err(PathError::PathTraversal)
        );
    }

    #[test]
    fn filesystem_paths_preserve_absolute_paths_and_reject_parent_segments() {
        assert_eq!(
            safe_dir_path("/var/lib/casterm").unwrap(),
            PathBuf::from("/var/lib/casterm")
        );
        assert!(safe_dir_path("../casterm").is_err());
        assert!(safe_dir_path("config\nfile").is_err());
    }
}
