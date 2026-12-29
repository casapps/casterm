//! System monospace font discovery
//!
//! The repo ships no embedded `.ttf`/`.otf` (see `TODO.AI.md` for the
//! deferred "bundle a Nerd Font" stretch goal), so the GUI locates a
//! monospace font already installed on the host. `CASTERM_GUI_FONT_PATH`
//! lets a user override the search entirely; otherwise a short list of
//! well-known monospace font paths is tried first, then a bounded
//! filesystem walk of the platform's font directories looks for anything
//! with "mono" in its file name.

use std::path::{Path, PathBuf};

use walkdir::WalkDir;

/// Well-known monospace font paths across common Linux distros, macOS, and
/// Windows. Checked before falling back to a directory walk.
const KNOWN_MONOSPACE_PATHS: &[&str] = &[
    "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
    "/usr/share/fonts/dejavu/DejaVuSansMono.ttf",
    "/usr/share/fonts/truetype/liberation/LiberationMono-Regular.ttf",
    "/usr/share/fonts/liberation-mono/LiberationMono-Regular.ttf",
    "/usr/share/fonts/truetype/noto/NotoSansMono-Regular.ttf",
    "/usr/share/fonts/TTF/DejaVuSansMono.ttf",
    "/usr/share/fonts/noto-mono/NotoSansMono-Regular.ttf",
    "/System/Library/Fonts/Menlo.ttc",
    "/System/Library/Fonts/Monaco.ttf",
    "/Library/Fonts/Menlo.ttc",
    "C:\\Windows\\Fonts\\consola.ttf",
    "C:\\Windows\\Fonts\\cascadiamono.ttf",
];

/// Platform font directories walked (bounded depth) when none of the
/// well-known paths exist.
const FONT_SEARCH_DIRS: &[&str] = &[
    "/usr/share/fonts",
    "/usr/local/share/fonts",
    "/run/host/fonts",
];

/// Locate a monospace font file to load for glyph rasterization.
///
/// Search order: `CASTERM_GUI_FONT_PATH` env override, then the well-known
/// path list, then a depth-bounded walk of the platform font directories
/// looking for a file name containing "mono" (case-insensitive), then
/// (last resort) the first `.ttf`/`.otf`/`.ttc` file found at all so the GUI
/// can still start with *a* font rather than failing outright.
pub fn find_monospace_font_path() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("CASTERM_GUI_FONT_PATH") {
        let path = PathBuf::from(p);
        if path.is_file() {
            return Some(path);
        }
    }

    for candidate in KNOWN_MONOSPACE_PATHS {
        let path = Path::new(candidate);
        if path.is_file() {
            return Some(path.to_path_buf());
        }
    }

    // Before the generic "mono"-named-file walk, look for a file matching
    // one of this platform's preferred font family names (e.g. "JetBrains
    // Mono" on Linux, "Menlo" on macOS) — a closer match to what the OS
    // ships by default than an arbitrary monospace font.
    let preferred_names: Vec<String> = crate::platform::Platform::default_fonts()
        .iter()
        .map(|n| n.to_ascii_lowercase().replace([' ', '-', '_'], ""))
        .collect();
    find_font_in_dirs(
        &FONT_SEARCH_DIRS
            .iter()
            .map(PathBuf::from)
            .collect::<Vec<_>>(),
        &preferred_names,
    )
}

fn find_font_in_dirs(dirs: &[PathBuf], preferred_names: &[String]) -> Option<PathBuf> {
    for dir in dirs {
        for entry in WalkDir::new(dir)
            .max_depth(6)
            .into_iter()
            .filter_map(|e| e.ok())
        {
            let path = entry.path();
            if !is_font_file(path) {
                continue;
            }
            let Some(stem) = path.file_stem().and_then(|n| n.to_str()) else {
                continue;
            };
            let normalized = stem.to_ascii_lowercase().replace([' ', '-', '_'], "");
            if preferred_names
                .iter()
                .any(|p| normalized.contains(p.as_str()))
            {
                return Some(path.to_path_buf());
            }
        }
    }

    let mut any_font: Option<PathBuf> = None;
    for dir in dirs {
        for entry in WalkDir::new(dir)
            .max_depth(6)
            .into_iter()
            .filter_map(|e| e.ok())
        {
            let path = entry.path();
            if !is_font_file(path) {
                continue;
            }
            let is_mono = path
                .file_name()
                .and_then(|n| n.to_str())
                .map(|n| n.to_ascii_lowercase().contains("mono"))
                .unwrap_or(false);
            if is_mono {
                return Some(path.to_path_buf());
            }
            if any_font.is_none() {
                any_font = Some(path.to_path_buf());
            }
        }
    }

    any_font
}

fn is_font_file(path: &Path) -> bool {
    path.is_file()
        && path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| matches!(ext.to_ascii_lowercase().as_str(), "ttf" | "otf" | "ttc"))
}

fn load_font_from_path(path: &Path) -> Option<fontdue::Font> {
    let bytes = std::fs::read(path).ok()?;
    fontdue::Font::from_bytes(bytes, fontdue::FontSettings::default()).ok()
}

/// Load a `fontdue::Font` from `find_monospace_font_path()`'s result.
pub fn load_font() -> Option<fontdue::Font> {
    let path = find_monospace_font_path()?;
    load_font_from_path(&path)
}

#[cfg(test)]
mod tests {
    use super::{find_font_in_dirs, is_font_file, load_font_from_path};
    use std::path::PathBuf;

    fn font_file(root: &std::path::Path, name: &str) -> PathBuf {
        let path = root.join(name);
        std::fs::write(&path, b"font fixture").unwrap();
        path
    }

    #[test]
    fn font_search_prefers_named_monospace_then_mono_then_any_font() {
        let root = tempfile::tempdir().unwrap();
        let preferred = font_file(root.path(), "JetBrainsMono-Regular.OTF");
        let dirs = vec![root.path().to_path_buf()];
        let names = vec!["jetbrainsmono".to_string()];

        assert_eq!(find_font_in_dirs(&dirs, &names), Some(preferred));
        let fallback_root = tempfile::tempdir().unwrap();
        font_file(fallback_root.path(), "Sans-Regular.ttf");
        font_file(fallback_root.path(), "MonoFallback.ttf");
        let fallback_dirs = vec![fallback_root.path().to_path_buf()];
        assert!(find_font_in_dirs(&fallback_dirs, &[]).is_some_and(|path| {
            path.file_name()
                .is_some_and(|name| name == "MonoFallback.ttf")
        }));
    }

    #[test]
    fn font_search_uses_generic_font_as_last_resort_and_skips_other_files() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("readme.txt"), b"not a font").unwrap();
        let generic = font_file(root.path(), "Sans-Regular.ttf");
        let dirs = vec![root.path().to_path_buf()];

        assert_eq!(find_font_in_dirs(&dirs, &[]), Some(generic));
        assert!(!is_font_file(&root.path().join("readme.txt")));
        assert!(find_font_in_dirs(&[], &[]).is_none());
    }

    #[test]
    fn loading_missing_and_invalid_font_data_returns_none() {
        let root = tempfile::tempdir().unwrap();
        assert!(load_font_from_path(&root.path().join("missing.ttf")).is_none());
        let invalid = font_file(root.path(), "invalid.ttf");
        assert!(load_font_from_path(&invalid).is_none());
    }
}
