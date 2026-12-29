//! Configuration loading and defaults

pub mod bool;
mod defaults;
pub mod path;
mod theme;

pub use bool::{is_falsy, is_truthy, parse_bool, parse_bool_or_default};
pub use defaults::*;
pub use theme::*;

use clap::{CommandFactory, FromArgMatches};
use figment::{
    Figment,
    providers::{Format, Serialized, Yaml},
};
use serde::{Deserialize, Deserializer, Serialize};
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Component, Path, PathBuf};

use crate::support::error::Result;

/// Parsed command-line state passed to the application runtime.
pub struct ServerConfig {
    pub(crate) cli: crate::cli::Cli,
    pub(crate) ready: Option<tokio::sync::oneshot::Sender<std::net::SocketAddr>>,
}

/// Parse process arguments into the runtime configuration envelope.
pub fn load(args: impl IntoIterator<Item = String>) -> Result<ServerConfig> {
    let args = args.into_iter().collect::<Vec<_>>();
    let binary_name = args
        .first()
        .and_then(|value| Path::new(value).file_name())
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "casterm".into());
    let matches = crate::cli::Cli::command()
        .name(binary_name)
        .try_get_matches_from(args)
        .unwrap_or_else(|error| error.exit());
    let cli = crate::cli::Cli::from_arg_matches(&matches).unwrap_or_else(|error| error.exit());
    Ok(ServerConfig { cli, ready: None })
}

/// Main configuration structure
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub output: OutputConfig,
    pub tui: TuiConfig,
    pub display: DisplayConfig,
    #[serde(deserialize_with = "deserialize_false_by_default")]
    pub debug: bool,
    pub defaults: DefaultsConfig,

    // Shell
    pub shell: ShellConfig,

    // Appearance
    pub theme: ThemeConfig,
    pub font: FontConfig,
    pub cursor: CursorConfig,

    // Behavior
    pub behavior: BehaviorConfig,

    // Multiplexer
    pub multiplexer: MultiplexerConfig,

    // Status bar
    pub status_bar: StatusBarConfig,

    // Key bindings
    pub keybindings: KeyBindingsConfig,

    // Connections
    pub connections: ConnectionsConfig,

    // Local file browser
    pub file_browser: FileBrowserConfig,

    // CLI and session logging
    #[serde(rename = "log", alias = "logging")]
    pub logging: LoggingConfig,

    // Updates
    pub updates: UpdatesConfig,
}

impl Config {
    /// Load defaults, the global CLI file, the user's CLI file and allowed environment overrides.
    pub fn load(path: Option<&Path>) -> Result<Self> {
        let mut figment = Figment::new().merge(Serialized::defaults(Config::default()));

        let user_path = match path {
            Some(path) => Self::resolve_user_config_path(path)?,
            None => Self::cli_config_path(),
        };
        Self::create_user_config_if_missing(&user_path)?;

        for config_path in [Self::global_config_path(), user_path] {
            if File::open(&config_path).is_ok() {
                figment = figment.merge(Yaml::file(&config_path));
            }
        }

        let mut config: Config = figment.extract()?;
        config.validate_values();
        config.apply_environment();
        config.validate_values();
        Ok(config)
    }

    /// Resolve the per-user interface preference file.
    pub fn cli_config_path() -> PathBuf {
        Self::config_dir().join("cli.yml")
    }

    /// Resolve the administrator-owned, read-only CLI defaults file.
    pub fn global_config_path() -> PathBuf {
        #[cfg(target_os = "macos")]
        let root = PathBuf::from("/Library/Application Support");
        #[cfg(any(target_os = "freebsd", target_os = "openbsd", target_os = "netbsd"))]
        let root = PathBuf::from("/usr/local/etc");
        #[cfg(target_os = "windows")]
        let root = std::env::var_os("ProgramData")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("C:\\ProgramData"));
        #[cfg(not(any(
            target_os = "macos",
            target_os = "freebsd",
            target_os = "openbsd",
            target_os = "netbsd",
            target_os = "windows"
        )))]
        let root = PathBuf::from("/etc");

        root.join(project_variable("internal_org", "casapps"))
            .join("cli")
            .join(format!(
                "{}.yml",
                project_variable("internal_name", env!("CARGO_PKG_NAME"))
            ))
    }

    fn resolve_user_config_path(path: &Path) -> Result<PathBuf> {
        if path.as_os_str().is_empty()
            || path.to_string_lossy().chars().any(char::is_control)
            || path
                .components()
                .any(|part| matches!(part, Component::ParentDir))
        {
            return Err(crate::support::error::CastermError::Config(
                "invalid configuration path".into(),
            ));
        }

        if path.is_dir() || path.extension().is_none() {
            Ok(path.join("cli.yml"))
        } else {
            Ok(path.to_path_buf())
        }
    }

    fn create_user_config_if_missing(path: &Path) -> Result<()> {
        let parent = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        fs::create_dir_all(parent)?;
        if parent != Path::new(".") {
            set_private_directory_permissions(parent)?;
        }

        if let Ok(metadata) = fs::metadata(path) {
            if !metadata.is_file() {
                return Err(crate::support::error::CastermError::Config(
                    "configuration path must be a regular file".into(),
                ));
            }
            set_private_file_permissions(path)?;
            return Ok(());
        }

        if fs::symlink_metadata(path).is_ok_and(|metadata| metadata.file_type().is_symlink()) {
            let target = fs::read_link(path)?;
            let target = if target.is_absolute() {
                target
            } else {
                parent.join(target)
            };
            if let Some(target_parent) = target.parent() {
                fs::create_dir_all(target_parent)?;
            }
            let mut options = OpenOptions::new();
            options.write(true).create(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            options.open(path)?.sync_all()?;
            set_private_file_permissions(path)?;
            return Ok(());
        }

        let temporary_path = path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&temporary_path)?;
        file.write_all(DEFAULT_CLI_CONFIG.as_bytes())?;
        file.sync_all()?;
        match fs::hard_link(&temporary_path, path) {
            Ok(()) => fs::remove_file(&temporary_path)?,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                fs::remove_file(&temporary_path)?;
                let metadata = fs::metadata(path)?;
                if !metadata.is_file() {
                    return Err(crate::support::error::CastermError::Config(
                        "configuration path must be a regular file".into(),
                    ));
                }
            }
            Err(error) => return Err(error.into()),
        }
        set_private_file_permissions(path)?;
        Ok(())
    }

    fn apply_environment(&mut self) {
        if let Ok(value) = std::env::var("CASTERM_OUTPUT_FORMAT")
            && !value.trim().is_empty()
        {
            if matches!(value.as_str(), "table" | "json" | "plain") {
                self.output.format = value;
            } else {
                tracing::warn!(
                    setting = "CASTERM_OUTPUT_FORMAT",
                    "ignoring invalid output format"
                );
            }
        }

        if let Ok(value) = std::env::var("CASTERM_OUTPUT_COLOR")
            && !value.trim().is_empty()
        {
            if value.eq_ignore_ascii_case("auto") {
                self.output.color = "auto".into();
            } else if let Ok(enabled) = parse_bool(&value, self.output.color != "off") {
                self.output.color = if enabled { "on" } else { "off" }.into();
            } else {
                tracing::warn!(
                    setting = "CASTERM_OUTPUT_COLOR",
                    "ignoring invalid color preference"
                );
            }
        }

        if let Ok(value) = std::env::var("CASTERM_OUTPUT_EMOJI")
            && !value.trim().is_empty()
        {
            match parse_bool(&value, self.output.emoji.unwrap_or(true)) {
                Ok(enabled) => self.output.emoji = Some(enabled),
                Err(_) => tracing::warn!(
                    setting = "CASTERM_OUTPUT_EMOJI",
                    "ignoring invalid emoji preference"
                ),
            }
        }

        if let Ok(value) = std::env::var("CASTERM_DEBUG") {
            self.debug = parse_bool_or_default("CASTERM_DEBUG", &value, self.debug);
        }
    }

    fn validate_values(&mut self) {
        if !matches!(self.output.format.as_str(), "table" | "json" | "plain") {
            tracing::warn!(
                setting = "output.format",
                "using the default for an invalid output format"
            );
            self.output.format = OutputConfig::default().format;
        }
        if self.output.color != "auto" && self.output.color != "on" && self.output.color != "off" {
            match parse_bool(&self.output.color, true) {
                Ok(enabled) => self.output.color = if enabled { "on" } else { "off" }.into(),
                Err(_) => {
                    tracing::warn!(
                        setting = "output.color",
                        "using the default for an invalid color preference"
                    );
                    self.output.color = OutputConfig::default().color;
                }
            }
        }
        if !matches!(self.output.pager.as_str(), "auto" | "always" | "never") {
            tracing::warn!(
                setting = "output.pager",
                "using the default for an invalid pager preference"
            );
            self.output.pager = OutputConfig::default().pager;
        }
        if !matches!(
            self.logging.level.as_str(),
            "debug" | "info" | "warn" | "error"
        ) {
            tracing::warn!(
                setting = "log.level",
                "using the default for an invalid log level"
            );
            self.logging.level = LoggingConfig::default().level;
        }
    }

    /// Get the config directory path
    pub fn config_dir() -> PathBuf {
        dirs::config_dir()
            .or_else(|| dirs::home_dir().map(|home| home.join(".config")))
            .unwrap_or_else(|| PathBuf::from(".config"))
            .join(project_variable("internal_org", "casapps"))
            .join(project_variable("internal_name", env!("CARGO_PKG_NAME")))
    }

    /// Get the data directory path
    pub fn data_dir() -> PathBuf {
        dirs::data_local_dir()
            .or_else(dirs::data_dir)
            .or_else(|| dirs::home_dir().map(|home| home.join(".local/share")))
            .unwrap_or_else(|| PathBuf::from(".local/share"))
            .join(project_variable("internal_org", "casapps"))
            .join(project_variable("internal_name", env!("CARGO_PKG_NAME")))
            .join("cli")
    }

    /// Get the cache directory path
    pub fn cache_dir() -> PathBuf {
        let base = dirs::cache_dir()
            .or_else(|| dirs::home_dir().map(|home| home.join(".cache")))
            .unwrap_or_else(|| PathBuf::from(".cache"))
            .join(project_variable("internal_org", "casapps"))
            .join(project_variable("internal_name", env!("CARGO_PKG_NAME")));
        #[cfg(target_os = "windows")]
        let base = base.join("cache");
        base
    }

    /// Get the log directory path
    pub fn log_dir() -> PathBuf {
        #[cfg(target_os = "macos")]
        let root = dirs::home_dir().map(|home| home.join("Library/Logs"));
        #[cfg(target_os = "windows")]
        let root = dirs::data_local_dir();
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        let root = dirs::home_dir().map(|home| home.join(".local/log"));

        let base = root
            .unwrap_or_else(|| PathBuf::from(".local/log"))
            .join(project_variable("internal_org", "casapps"))
            .join(project_variable("internal_name", env!("CARGO_PKG_NAME")));
        #[cfg(target_os = "windows")]
        let base = base.join("logs");
        base
    }
}

fn project_variable(key: &str, fallback: &str) -> String {
    let in_variables = include_str!("../../IDEA.md")
        .split_once("## Project variables")
        .map(|(_, tail)| {
            tail.split_once("\n## ")
                .map_or(tail, |(section, _)| section)
        });
    in_variables
        .and_then(|section| {
            section.lines().find_map(|line| {
                let (name, value) = line.split_once(':')?;
                (name.trim() == key).then(|| value.trim().to_owned())
            })
        })
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| fallback.to_owned())
}

fn set_private_directory_permissions(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

fn set_private_file_permissions(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

const DEFAULT_CLI_CONFIG: &str = "# CASTERM per-user CLI preferences. Uncomment only settings you change.\n\
# Output preferences\n\
# output:\n\
#   format: table\n\
#   color: auto\n\
#   emoji: true\n\
#   pager: auto\n\
#   quiet: false\n\
#   verbose: false\n\
# tui:\n\
#   enabled: true\n\
#   mouse: true\n\
#   unicode: true\n\
#   theme: dark\n\
# display:\n\
#   mode: auto\n\
# log:\n\
#   level: warn\n\
#   file: \"\"\n\
#   rotate: weekly,50MB\n\
#   keep: none\n\
#   compress: false\n\
#   session_logging: false\n\
#   log_filename_pattern: \"%Y%m%d-%H%M%S-{session}.log\"\n\
#   log_timestamps: true\n\
#   log_strip_ansi: true\n\
# debug: false\n\
# defaults:\n\
#   lang: auto\n\
# shell:\n\
#   path: null\n\
#   args: []\n\
#   login: true\n\
# theme:\n\
#   mode: dark\n\
#   name: dracula\n\
#   file: \"\"\n\
# font:\n\
#   family: SauceCodePro Nerd Font\n\
#   size: 14.0\n\
#   line_height: 1.2\n\
#   ligatures: true\n\
# cursor:\n\
#   shape: ibeam\n\
#   blink: true\n\
#   blink_interval: 530\n\
#   color: \"#008080\"\n\
# behavior:\n\
#   scrollback_lines: 10000\n\
#   audible_bell: false\n\
#   visual_bell: true\n\
#   confirm_paste: true\n\
#   close_on_exit: on_clean_exit\n\
#   url_detection: true\n\
# multiplexer:\n\
#   prefix_key: Ctrl+Space\n\
#   mouse: true\n\
#   default_layout: even\n\
#   auto_rename: true\n\
#   restore_sessions: always\n\
# status_bar:\n\
#   enabled: true\n\
#   position: bottom\n\
#   left: [mode, session, window]\n\
#   center: [pane_title]\n\
#   right: [git_branch, hostname, time]\n\
# keybindings:\n\
#   copy_mode_style: vi\n\
#   bindings: []\n\
# connections:\n\
#   default_ssh_port: 22\n\
#   ssh_keepalive: 60\n\
#   auto_reconnect: true\n\
# file_browser:\n\
#   enabled: true\n\
#   width: 30\n\
#   position: left\n\
#   show_hidden: false\n\
#   keybinding: C-t\n\
# updates:\n\
#   channel: stable\n\
#   check_on_startup: true\n\
#   auto_update: false\n";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct OutputConfig {
    #[serde(deserialize_with = "deserialize_scalar_text")]
    pub format: String,
    #[serde(deserialize_with = "deserialize_color_preference")]
    pub color: String,
    #[serde(deserialize_with = "deserialize_optional_boolish")]
    pub emoji: Option<bool>,
    #[serde(deserialize_with = "deserialize_scalar_text")]
    pub pager: String,
    #[serde(deserialize_with = "deserialize_false_by_default")]
    pub quiet: bool,
    #[serde(deserialize_with = "deserialize_false_by_default")]
    pub verbose: bool,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum ColorPreferenceValue {
    Text(String),
    Bool(bool),
    Number(i64),
}

fn deserialize_color_preference<'de, D>(deserializer: D) -> std::result::Result<String, D::Error>
where
    D: Deserializer<'de>,
{
    let value = ColorPreferenceValue::deserialize(deserializer)?;
    Ok(match value {
        ColorPreferenceValue::Text(value) => value,
        ColorPreferenceValue::Bool(true) => "on".into(),
        ColorPreferenceValue::Bool(false) => "off".into(),
        ColorPreferenceValue::Number(value) => value.to_string(),
    })
}

fn deserialize_scalar_text<'de, D>(deserializer: D) -> std::result::Result<String, D::Error>
where
    D: Deserializer<'de>,
{
    ColorPreferenceValue::deserialize(deserializer).map(|value| match value {
        ColorPreferenceValue::Text(value) => value,
        ColorPreferenceValue::Bool(value) => value.to_string(),
        ColorPreferenceValue::Number(value) => value.to_string(),
    })
}

impl Default for OutputConfig {
    fn default() -> Self {
        Self {
            format: "table".into(),
            color: "auto".into(),
            emoji: None,
            pager: "auto".into(),
            quiet: false,
            verbose: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct TuiConfig {
    #[serde(deserialize_with = "deserialize_true_by_default")]
    pub enabled: bool,
    #[serde(deserialize_with = "deserialize_true_by_default")]
    pub mouse: bool,
    #[serde(deserialize_with = "deserialize_true_by_default")]
    pub unicode: bool,
    pub theme: TuiTheme,
}

impl Default for TuiConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            mouse: true,
            unicode: true,
            theme: TuiTheme::Dark,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Default, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum TuiTheme {
    #[default]
    Dark,
    Light,
    System,
}

impl<'de> Deserialize<'de> for TuiTheme {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = deserialize_scalar_text(deserializer)?;
        match value.as_str() {
            "dark" => Ok(Self::Dark),
            "light" => Ok(Self::Light),
            "system" => Ok(Self::System),
            _ => {
                tracing::warn!(setting = "tui.theme", "using dark for an invalid TUI theme");
                Ok(Self::Dark)
            }
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct DisplayConfig {
    pub mode: DisplayMode,
}

#[derive(Debug, Clone, Copy, Serialize, Default, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum DisplayMode {
    #[default]
    Auto,
    Gui,
    Tui,
}

impl<'de> Deserialize<'de> for DisplayMode {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = deserialize_scalar_text(deserializer)?;
        match value.as_str() {
            "auto" => Ok(Self::Auto),
            "gui" => Ok(Self::Gui),
            "tui" => Ok(Self::Tui),
            _ => {
                tracing::warn!(
                    setting = "display.mode",
                    "using auto for an invalid display mode"
                );
                Ok(Self::Auto)
            }
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct DefaultsConfig {
    pub lang: String,
}

impl Default for DefaultsConfig {
    fn default() -> Self {
        Self {
            lang: "auto".into(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ShellConfig {
    /// Full path to shell binary
    pub path: Option<PathBuf>,
    /// Shell arguments
    pub args: Vec<String>,
    /// Login shell
    #[serde(deserialize_with = "deserialize_true_by_default")]
    pub login: bool,
}

impl Default for ShellConfig {
    fn default() -> Self {
        Self {
            path: None,
            args: Vec::new(),
            login: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct FontConfig {
    /// Font family name
    pub family: String,
    /// Font size in points
    pub size: f32,
    /// Line height multiplier
    pub line_height: f32,
    /// Enable ligatures
    #[serde(deserialize_with = "deserialize_true_by_default")]
    pub ligatures: bool,
}

impl Default for FontConfig {
    fn default() -> Self {
        Self {
            family: "Source Code Pro".to_string(),
            size: 12.0,
            line_height: 1.2,
            ligatures: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct CursorConfig {
    /// Cursor shape: block, ibeam, underline
    pub shape: CursorShape,
    /// Cursor blink
    #[serde(deserialize_with = "deserialize_true_by_default")]
    pub blink: bool,
    /// Blink interval in milliseconds
    pub blink_interval: u32,
    /// Cursor color (hex or theme reference)
    pub color: String,
}

impl Default for CursorConfig {
    fn default() -> Self {
        Self {
            shape: CursorShape::IBeam,
            blink: true,
            blink_interval: 530,
            color: "#008080".to_string(), // Teal
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum CursorShape {
    Block,
    #[default]
    IBeam,
    Underline,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct BehaviorConfig {
    /// Scrollback buffer lines
    pub scrollback_lines: u32,
    /// Enable audible bell
    #[serde(deserialize_with = "deserialize_false_by_default")]
    pub audible_bell: bool,
    /// Enable visual bell
    #[serde(deserialize_with = "deserialize_true_by_default")]
    pub visual_bell: bool,
    /// Confirm before paste of dangerous content
    #[serde(deserialize_with = "deserialize_true_by_default")]
    pub confirm_paste: bool,
    /// Close window on shell exit
    pub close_on_exit: CloseOnExit,
    /// Enable URL detection
    #[serde(deserialize_with = "deserialize_true_by_default")]
    pub url_detection: bool,
}

impl Default for BehaviorConfig {
    fn default() -> Self {
        Self {
            scrollback_lines: 10000,
            audible_bell: false,
            visual_bell: true,
            confirm_paste: true,
            close_on_exit: CloseOnExit::OnCleanExit,
            url_detection: true,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum CloseOnExit {
    Always,
    Never,
    #[default]
    OnCleanExit,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct MultiplexerConfig {
    /// Prefix key
    pub prefix_key: String,
    /// Mouse support
    #[serde(deserialize_with = "deserialize_true_by_default")]
    pub mouse: bool,
    /// Default layout for new windows
    pub default_layout: String,
    /// Auto-rename windows
    #[serde(deserialize_with = "deserialize_true_by_default")]
    pub auto_rename: bool,
    /// Startup restore policy for saved sessions.
    #[serde(deserialize_with = "deserialize_restore_policy")]
    pub restore_sessions: RestorePolicy,
}

#[derive(Debug, Clone, Copy, Serialize, Default, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum RestorePolicy {
    Ask,
    None,
    #[default]
    Always,
}

impl Default for MultiplexerConfig {
    fn default() -> Self {
        Self {
            prefix_key: "Ctrl+Space".to_string(),
            mouse: true,
            default_layout: "even".to_string(),
            auto_rename: true,
            restore_sessions: RestorePolicy::Always,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct StatusBarConfig {
    /// Enable status bar
    #[serde(deserialize_with = "deserialize_true_by_default")]
    pub enabled: bool,
    /// Position: top or bottom
    pub position: StatusBarPosition,
    /// Left segments
    pub left: Vec<String>,
    /// Center segments
    pub center: Vec<String>,
    /// Right segments
    pub right: Vec<String>,
}

impl Default for StatusBarConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            position: StatusBarPosition::Bottom,
            left: vec![
                "mode".to_string(),
                "session".to_string(),
                "window".to_string(),
            ],
            center: vec!["pane_title".to_string()],
            right: vec![
                "git_branch".to_string(),
                "hostname".to_string(),
                "time".to_string(),
            ],
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum StatusBarPosition {
    Top,
    #[default]
    Bottom,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct KeyBindingsConfig {
    /// Copy mode style: vi or emacs
    pub copy_mode_style: CopyModeStyle,
    /// Custom key bindings
    pub bindings: Vec<KeyBinding>,
}

impl Default for KeyBindingsConfig {
    fn default() -> Self {
        Self {
            copy_mode_style: CopyModeStyle::Vi,
            bindings: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum CopyModeStyle {
    #[default]
    Vi,
    Emacs,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KeyBinding {
    pub key: String,
    pub action: String,
    #[serde(default)]
    pub context: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ConnectionsConfig {
    /// Default SSH port
    pub default_ssh_port: u16,
    /// SSH keepalive interval (seconds)
    pub ssh_keepalive: u32,
    /// Auto-reconnect on disconnect
    #[serde(deserialize_with = "deserialize_true_by_default")]
    pub auto_reconnect: bool,
}

impl Default for ConnectionsConfig {
    fn default() -> Self {
        Self {
            default_ssh_port: 22,
            ssh_keepalive: 60,
            auto_reconnect: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct FileBrowserConfig {
    /// Enable the built-in local file browser tree panel
    #[serde(deserialize_with = "deserialize_true_by_default")]
    pub enabled: bool,
    /// Panel width in columns/cells
    pub width: u16,
    /// Panel position: left or right
    pub position: FileBrowserPosition,
    /// Show dotfiles/hidden entries
    #[serde(deserialize_with = "deserialize_false_by_default")]
    pub show_hidden: bool,
    /// Toggle keybinding, in the same chord-spec syntax as other bindings
    /// (see `app::keybindings::KeyChord::parse`). Global/unprefixed by
    /// design so it doesn't require the `C-Space` prefix.
    pub keybinding: String,
}

impl Default for FileBrowserConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            width: 30,
            position: FileBrowserPosition::Left,
            show_hidden: false,
            keybinding: "C-t".to_string(),
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum FileBrowserPosition {
    #[default]
    Left,
    Right,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct LoggingConfig {
    /// Log level for CLI output and diagnostics
    #[serde(deserialize_with = "deserialize_scalar_text")]
    pub level: String,
    /// Empty selects the platform CLI log path
    pub file: String,
    /// Rotation policy
    pub rotate: String,
    /// Number or policy of rotated files to retain
    pub keep: String,
    /// Compress rotated files
    #[serde(deserialize_with = "deserialize_false_by_default")]
    pub compress: bool,
    /// Enable session logging
    #[serde(deserialize_with = "deserialize_false_by_default")]
    pub session_logging: bool,
    /// Log directory
    pub log_directory: PathBuf,
    /// Log filename pattern
    pub log_filename_pattern: String,
    /// Add timestamps to log
    #[serde(deserialize_with = "deserialize_true_by_default")]
    pub log_timestamps: bool,
    /// Strip ANSI from logs
    #[serde(deserialize_with = "deserialize_true_by_default")]
    pub log_strip_ansi: bool,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum BooleanPreferenceValue {
    Text(String),
    Bool(bool),
    Number(i64),
}

fn boolean_preference(value: BooleanPreferenceValue, default: bool) -> bool {
    let text = match value {
        BooleanPreferenceValue::Text(value) => value,
        BooleanPreferenceValue::Bool(value) => return value,
        BooleanPreferenceValue::Number(value) => value.to_string(),
    };
    parse_bool(&text, default).unwrap_or_else(|error| {
        tracing::warn!(%error, "using the default for an invalid boolean configuration value");
        default
    })
}

fn deserialize_false_by_default<'de, D>(deserializer: D) -> std::result::Result<bool, D::Error>
where
    D: Deserializer<'de>,
{
    BooleanPreferenceValue::deserialize(deserializer).map(|value| boolean_preference(value, false))
}

fn deserialize_true_by_default<'de, D>(deserializer: D) -> std::result::Result<bool, D::Error>
where
    D: Deserializer<'de>,
{
    BooleanPreferenceValue::deserialize(deserializer).map(|value| boolean_preference(value, true))
}

fn deserialize_optional_boolish<'de, D>(
    deserializer: D,
) -> std::result::Result<Option<bool>, D::Error>
where
    D: Deserializer<'de>,
{
    Option::<BooleanPreferenceValue>::deserialize(deserializer)
        .map(|value| value.map(|value| boolean_preference(value, false)))
}

#[derive(Deserialize)]
#[serde(untagged)]
enum RestorePolicyValue {
    Text(String),
    Bool(bool),
    Number(i64),
}

fn deserialize_restore_policy<'de, D>(
    deserializer: D,
) -> std::result::Result<RestorePolicy, D::Error>
where
    D: Deserializer<'de>,
{
    let value = RestorePolicyValue::deserialize(deserializer)?;
    let text = match value {
        RestorePolicyValue::Text(value) => value,
        RestorePolicyValue::Bool(value) => {
            return Ok(if value {
                RestorePolicy::Always
            } else {
                RestorePolicy::None
            });
        }
        RestorePolicyValue::Number(value) => value.to_string(),
    };
    match text.trim().to_ascii_lowercase().as_str() {
        "ask" => Ok(RestorePolicy::Ask),
        "none" => Ok(RestorePolicy::None),
        "always" => Ok(RestorePolicy::Always),
        value => match parse_bool(value, true) {
            Ok(true) => Ok(RestorePolicy::Always),
            Ok(false) => Ok(RestorePolicy::None),
            Err(_) => {
                tracing::warn!(
                    setting = "multiplexer.restore_sessions",
                    "using always for an invalid restore policy"
                );
                Ok(RestorePolicy::Always)
            }
        },
    }
}

impl Default for LoggingConfig {
    fn default() -> Self {
        Self {
            level: "warn".to_string(),
            file: String::new(),
            rotate: "weekly,50MB".to_string(),
            keep: "none".to_string(),
            compress: false,
            session_logging: false,
            log_directory: Config::log_dir(),
            log_filename_pattern: "%Y%m%d-%H%M%S-{session}.log".to_string(),
            log_timestamps: true,
            log_strip_ansi: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdatesConfig {
    /// Update channel: stable, beta, daily
    pub channel: UpdateChannel,
    /// Check for updates on startup
    #[serde(deserialize_with = "deserialize_true_by_default")]
    pub check_on_startup: bool,
    /// Auto-update (never without confirmation)
    #[serde(deserialize_with = "deserialize_false_by_default")]
    pub auto_update: bool,
}

impl Default for UpdatesConfig {
    fn default() -> Self {
        Self {
            channel: UpdateChannel::Stable,
            check_on_startup: true,
            auto_update: false,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum UpdateChannel {
    #[default]
    Stable,
    Beta,
    Daily,
}

#[cfg(test)]
mod tests {
    use super::{
        BooleanPreferenceValue, Config, DisplayMode, MultiplexerConfig, OutputConfig,
        RestorePolicy, TuiTheme, boolean_preference,
    };
    use std::fs;
    use std::path::{Path, PathBuf};

    #[test]
    fn display_mode_and_tui_theme_use_specified_values() {
        let config: Config = serde_yaml::from_str(
            "display:\n  mode: gui\ntui:\n  theme: system\n  enabled: yes\noutput:\n  color: false\n  emoji: no\n",
        )
        .unwrap();

        assert_eq!(config.display.mode, DisplayMode::Gui);
        assert_eq!(config.tui.theme, TuiTheme::System);
        assert!(config.tui.enabled);
        assert_eq!(config.output.color, "off");
        assert_eq!(config.output.emoji, Some(false));
    }

    #[test]
    fn invalid_display_preferences_fall_back_to_spec_defaults() {
        let config: Config =
            serde_yaml::from_str("display:\n  mode: native\ntui:\n  theme: solarized\n").unwrap();

        assert_eq!(config.display.mode, DisplayMode::Auto);
        assert_eq!(config.tui.theme, TuiTheme::Dark);
    }

    #[test]
    fn cli_output_defaults_match_the_key_reference() {
        let output = OutputConfig::default();

        assert_eq!(output.format, "table");
        assert_eq!(output.color, "auto");
        assert_eq!(output.pager, "auto");
        assert_eq!(output.emoji, None);
    }

    #[test]
    fn restore_policy_accepts_named_and_boolean_values() {
        let ask: MultiplexerConfig = serde_yaml::from_str("restore_sessions: ask\n").unwrap();
        let disabled: MultiplexerConfig =
            serde_yaml::from_str("restore_sessions: false\n").unwrap();
        let enabled: MultiplexerConfig =
            serde_yaml::from_str("restore_sessions: always\n").unwrap();

        assert_eq!(ask.restore_sessions, RestorePolicy::Ask);
        assert_eq!(disabled.restore_sessions, RestorePolicy::None);
        assert_eq!(enabled.restore_sessions, RestorePolicy::Always);
        assert_eq!(
            MultiplexerConfig::default().restore_sessions,
            RestorePolicy::Always
        );
    }

    #[test]
    fn explicit_config_directory_resolves_to_cli_yml() {
        assert_eq!(
            Config::resolve_user_config_path(Path::new("/home/user/custom")).unwrap(),
            PathBuf::from("/home/user/custom/cli.yml")
        );
        assert_eq!(
            Config::resolve_user_config_path(Path::new("/home/user/custom.yml")).unwrap(),
            PathBuf::from("/home/user/custom.yml")
        );
        assert!(Config::resolve_user_config_path(Path::new("../outside")).is_err());
    }

    #[test]
    fn first_use_config_is_private_comment_only_and_not_replaced() {
        let temp_root = std::env::var_os("TMPDIR")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/tmp")))
            .expect("the test environment must define TMPDIR or HOME");
        let run_root = temp_root
            .join(super::project_variable("project_org", "casapps"))
            .join(super::project_variable(
                "internal_name",
                env!("CARGO_PKG_NAME"),
            ))
            .join("runs");
        fs::create_dir_all(&run_root).unwrap();
        let run = tempfile::Builder::new()
            .prefix(&format!(
                "{}-config-",
                super::project_variable("internal_name", env!("CARGO_PKG_NAME"))
            ))
            .tempdir_in(run_root)
            .unwrap();
        let path = run.path().join("cli.yml");

        Config::create_user_config_if_missing(&path).unwrap();
        let contents = fs::read_to_string(&path).unwrap();
        assert!(contents.contains("#   mode: auto"));
        assert!(!contents.lines().any(|line| line == "display:"));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
            assert_eq!(
                fs::metadata(run.path()).unwrap().permissions().mode() & 0o777,
                0o700
            );
        }

        fs::write(&path, "display:\n  mode: tui\n").unwrap();
        Config::create_user_config_if_missing(&path).unwrap();
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "display:\n  mode: tui\n"
        );
    }

    #[test]
    fn boolean_config_values_use_the_shared_word_list() {
        assert!(boolean_preference(
            BooleanPreferenceValue::Text("allow".into()),
            false
        ));
        assert!(!boolean_preference(
            BooleanPreferenceValue::Text("nope".into()),
            true
        ));
        assert!(boolean_preference(BooleanPreferenceValue::Number(1), false));
        assert!(!boolean_preference(BooleanPreferenceValue::Number(0), true));
    }
}
