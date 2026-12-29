use std::env;
use std::fmt;
use std::fs::OpenOptions;
use std::io::{self, Read};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use crate::term::color::{ANSI_16, ANSI_16_LIGHT, DEFAULT_BG, DEFAULT_FG, Rgb};

pub const DEFAULT_SCROLLBACK_LINES: usize = 3_000;
pub const MAX_SCROLLBACK_LINES: usize = 100_000;
pub const DEFAULT_FONT_PX: f32 = 15.0;
pub const DEFAULT_PADDING_LOGICAL: usize = 8;
const MAX_CONFIG_FILE_BYTES: u64 = 64 * 1024;

/// Default cursor shape configured via `cursor_style`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum CursorStyle {
    #[default]
    Block,
    Beam,
    Underline,
}

impl CursorStyle {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "block" => Ok(Self::Block),
            "beam" => Ok(Self::Beam),
            "underline" => Ok(Self::Underline),
            _ => Err(format!(
                "invalid cursor_style '{raw}' (expected 'block', 'beam', or 'underline')"
            )),
        }
    }
}

/// Top bar visibility mode configured via `topbar`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum TopbarMode {
    /// Hide the CSD topbar when the compositor negotiates server-side decorations (`Mode::ServerSide`),
    /// and show it under client-side / floating compositors.
    #[default]
    Auto,
    /// Always show the built-in top bar.
    On,
    /// Always hide the built-in top bar.
    Off,
}

impl TopbarMode {
    pub fn parse(raw: &str) -> Result<Self, String> {
        let trimmed = raw.trim();
        if trimmed.eq_ignore_ascii_case("auto") {
            return Ok(Self::Auto);
        }
        parse_bool_value("topbar", raw).map(|on| if on { Self::On } else { Self::Off }).map_err(|_| {
            format!(
                "invalid topbar value '{raw}' (expected 'auto', 'on', 'off', 'true', 'false', 'yes', 'no', '1', or '0')"
            )
        })
    }

    /// Resolves whether the CSD top bar should be rendered given compositor decoration mode.
    #[inline]
    pub const fn is_shown(self, server_side_decorations: bool) -> bool {
        match self {
            Self::Auto => !server_side_decorations,
            Self::On => true,
            Self::Off => false,
        }
    }
}

/// CLI flag overrides retained across `SIGUSR1` live config reloads so flags such as
/// `--no-osc52` or `--no-topbar` are never clobbered by reloading the config file.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CliOverrides {
    pub osc52: Option<bool>,
    pub topbar: Option<TopbarMode>,
    pub background: Option<Rgb>,
    pub foreground: Option<Rgb>,
    pub scrollback_lines: Option<usize>,
    pub font_path: Option<String>,
    pub font_size: Option<f32>,
    pub padding_logical: Option<usize>,
    pub cursor_style: Option<CursorStyle>,
    pub cursor_color: Option<Rgb>,
}

impl CliOverrides {
    /// Re-applies all CLI-specified overrides onto a freshly loaded `AppConfig`.
    pub fn apply_to(&self, cfg: &mut AppConfig) {
        if let Some(osc52) = self.osc52 {
            cfg.osc52 = osc52;
        }
        if let Some(topbar) = self.topbar {
            cfg.topbar = topbar;
        }
        if let Some(bg) = self.background {
            cfg.background = bg;
        }
        if let Some(fg) = self.foreground {
            cfg.foreground = fg;
        }
        if let Some(scrollback) = self.scrollback_lines {
            cfg.scrollback_lines = scrollback;
        }
        if let Some(ref font_path) = self.font_path {
            cfg.font_path = Some(font_path.clone());
        }
        if let Some(font_size) = self.font_size {
            cfg.font_size = font_size;
        }
        if let Some(padding) = self.padding_logical {
            cfg.padding_logical = padding;
        }
        if let Some(cursor_style) = self.cursor_style {
            cfg.cursor_style = cursor_style;
        }
        if let Some(cursor_color) = self.cursor_color {
            cfg.cursor_color = Some(cursor_color);
        }
        cfg.apply_adaptive_palette();
    }
}

/// Effective runtime configuration merged from defaults, config file, and CLI flags.
#[derive(Clone, Debug, PartialEq)]
pub struct AppConfig {
    pub background: Rgb,
    pub foreground: Rgb,
    pub theme_accent: Option<Rgb>,
    pub theme_muted: Option<Rgb>,
    pub theme_border: Option<Rgb>,
    pub palette: [Rgb; 16],
    pub explicit_palette_mask: u16,
    pub cursor_color: Option<Rgb>,
    pub cursor_style: CursorStyle,
    pub topbar: TopbarMode,
    pub osc52: bool,
    pub font_path: Option<String>,
    pub font_size: f32,
    pub scrollback_lines: usize,
    pub padding_logical: usize,
    pub title: Option<String>,
    pub app_id: Option<String>,
    pub working_dir: Option<String>,
    pub command: Option<Vec<String>>,
    pub config_path: Option<PathBuf>,
}

impl AppConfig {
    /// Adapts unconfigured ANSI palette slots (`0..16`) to a high-contrast light or dark
    /// palette based on `self.background.is_light()`, preserving any explicitly configured
    /// `color0..color15` overrides.
    pub fn apply_adaptive_palette(&mut self) {
        let defaults = if self.background.is_light() {
            &ANSI_16_LIGHT
        } else {
            &ANSI_16
        };
        if self.explicit_palette_mask == 0 {
            self.palette = *defaults;
        } else {
            for (idx, slot) in self.palette.iter_mut().enumerate() {
                if (self.explicit_palette_mask & (1u16 << idx)) == 0 {
                    *slot = defaults[idx];
                }
            }
        }
    }
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            background: DEFAULT_BG,
            foreground: DEFAULT_FG,
            theme_accent: None,
            theme_muted: None,
            theme_border: None,
            palette: ANSI_16,
            explicit_palette_mask: 0,
            cursor_color: None,
            cursor_style: CursorStyle::default(),
            topbar: TopbarMode::default(),
            osc52: false,
            font_path: None,
            font_size: DEFAULT_FONT_PX,
            scrollback_lines: DEFAULT_SCROLLBACK_LINES,
            padding_logical: DEFAULT_PADDING_LOGICAL,
            title: None,
            app_id: None,
            working_dir: None,
            command: None,
            config_path: None,
        }
    }
}

fn xdg_config_base_from(xdg: Option<&str>, home: Option<&str>) -> Option<PathBuf> {
    if let Some(xdg) = xdg {
        let trimmed = xdg.trim();
        if !trimmed.is_empty() && Path::new(trimmed).is_absolute() {
            return Some(PathBuf::from(trimmed));
        }
    }
    let home = home?;
    if home.trim().is_empty() {
        return None;
    }
    Some(PathBuf::from(home).join(".config"))
}

fn default_suite_theme_path_from(xdg: Option<&str>, home: Option<&str>) -> Option<PathBuf> {
    Some(xdg_config_base_from(xdg, home)?.join("wls").join("theme.conf"))
}

fn default_config_candidates_from(xdg: Option<&str>, home: Option<&str>) -> Option<[PathBuf; 2]> {
    let base_dir = xdg_config_base_from(xdg, home)?.join("wls-term");
    Some([base_dir.join("config"), base_dir.join("config.conf")])
}

enum ReadConfigError {
    Io(io::Error),
    Invalid(String),
}

impl fmt::Display for ReadConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(err) => err.fmt(f),
            Self::Invalid(msg) => f.write_str(msg),
        }
    }
}

/// Loads configuration from `explicit_path` (must exist if provided), `$WLS_TERM_CONFIG`
/// (must exist if set and non-empty), or the optional XDG default (`config` or `config.conf`).
pub fn load_config_file(explicit_path: Option<&Path>) -> Result<AppConfig, String> {
    load_config_with_source(explicit_path).map(|(cfg, _)| cfg)
}

/// Loads configuration and also returns the resolved file path if one was read.
pub fn load_config_with_source(
    explicit_path: Option<&Path>,
) -> Result<(AppConfig, Option<PathBuf>), String> {
    let env_config = env::var("WLS_TERM_CONFIG").ok();
    let xdg = env::var("XDG_CONFIG_HOME").ok();
    let home = env::var("HOME").ok();
    load_config_with_env(
        explicit_path,
        env_config.as_deref(),
        xdg.as_deref(),
        home.as_deref(),
    )
}

fn load_config_with_env(
    explicit_path: Option<&Path>,
    env_config: Option<&str>,
    xdg: Option<&str>,
    home: Option<&str>,
) -> Result<(AppConfig, Option<PathBuf>), String> {
    if let Some(path) = explicit_path {
        let cfg = load_required_config_file(path, home)?;
        return Ok((cfg, Some(path.to_path_buf())));
    }
    if let Some(env_raw) = env_config.map(str::trim).filter(|s| !s.is_empty()) {
        let expanded = PathBuf::from(expand_tilde_with_home(env_raw, home));
        let cfg = load_required_config_file(&expanded, home)?;
        return Ok((cfg, Some(expanded)));
    }
    let mut base = AppConfig::default();
    if let Some(theme_path) = default_suite_theme_path_from(xdg, home) {
        apply_optional_suite_theme(&mut base, &theme_path)?;
    }
    let Some(candidates) = default_config_candidates_from(xdg, home) else {
        base.apply_adaptive_palette();
        return Ok((base, None));
    };
    load_optional_config_candidates_with_base(base, &candidates, home)
}

fn load_required_config_file(path: &Path, home: Option<&str>) -> Result<AppConfig, String> {
    let text = read_bounded_config(path)
        .map_err(|e| format!("failed to read config '{}': {e}", path.display()))?;
    parse_config_str_with_home(&text, home).map_err(|e| format!("in '{}': {e}", path.display()))
}

fn load_optional_config_candidates_with_base(
    mut base: AppConfig,
    candidates: &[PathBuf],
    home: Option<&str>,
) -> Result<(AppConfig, Option<PathBuf>), String> {
    for path in candidates {
        match read_bounded_config(path) {
            Ok(text) => {
                parse_config_str_into(&mut base, &text, home)
                    .map_err(|e| format!("in '{}': {e}", path.display()))?;
                base.apply_adaptive_palette();
                return Ok((base, Some(path.clone())));
            }
            Err(ReadConfigError::Io(err)) if err.kind() == io::ErrorKind::NotFound => continue,
            Err(err) => {
                return Err(format!("failed to read config '{}': {err}", path.display()));
            }
        }
    }
    base.apply_adaptive_palette();
    Ok((base, None))
}

#[cfg(test)]
fn load_optional_config_file(path: &Path) -> Result<AppConfig, String> {
    let home = env::var("HOME").ok();
    load_optional_config_candidates_with_base(
        AppConfig::default(),
        &[path.to_path_buf()],
        home.as_deref(),
    )
    .map(|(cfg, _)| cfg)
}

fn read_bounded_config(path: &Path) -> Result<String, ReadConfigError> {
    // Open non-blockingly first (`O_NONBLOCK | O_CLOEXEC | O_NOCTTY`) and inspect `fstat` on the
    // open FD + bounded `take` read (prevents TOCTOU, controlling-TTY acquisition, and FIFO hangs).
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC | libc::O_NOCTTY)
        .open(path)
        .map_err(ReadConfigError::Io)?;
    let meta = file.metadata().map_err(ReadConfigError::Io)?;
    if !meta.is_file() {
        return Err(ReadConfigError::Invalid(
            "path is not a regular file".to_string(),
        ));
    }
    if meta.len() > MAX_CONFIG_FILE_BYTES {
        return Err(ReadConfigError::Invalid(format!(
            "config file exceeds {MAX_CONFIG_FILE_BYTES} bytes"
        )));
    }
    let mut text = String::new();
    file.take(MAX_CONFIG_FILE_BYTES + 1)
        .read_to_string(&mut text)
        .map_err(ReadConfigError::Io)?;
    if text.len() as u64 > MAX_CONFIG_FILE_BYTES {
        return Err(ReadConfigError::Invalid(format!(
            "config file exceeds {MAX_CONFIG_FILE_BYTES} bytes"
        )));
    }
    Ok(text)
}

/// Parses a zero-dependency `key = value` configuration document.
#[cfg(test)]
pub fn parse_config_str(input: &str) -> Result<AppConfig, String> {
    let home = env::var("HOME").ok();
    parse_config_str_with_home(input, home.as_deref())
}

/// Parses a shared suite theme color token (`#RRGGBB`, `#RRGGBBAA` ignoring alpha, `#RGB`, or preset).
fn parse_theme_rgb(raw: &str) -> Result<Rgb, String> {
    let trimmed = raw.trim();
    let hex = trimmed.strip_prefix('#').unwrap_or(trimmed);
    if hex.len() == 8 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Rgb::parse(&hex[..6]);
    }
    Rgb::parse(trimmed)
}

/// Strips an inline `# ...` comment preceded by ASCII whitespace outside quotes while
/// preserving hex colors such as `#RRGGBB` and `#RRGGBBAA`.
fn strip_inline_comment(raw: &str) -> &str {
    let s = raw.trim();
    let bytes = s.as_bytes();
    let mut quote: Option<u8> = None;
    for (idx, &b) in bytes.iter().enumerate() {
        match quote {
            Some(q) => {
                if b == q {
                    quote = None;
                }
            }
            None => {
                if (b == b'"' || b == b'\'') && idx == 0 {
                    quote = Some(b);
                } else if b == b'#' && idx > 0 && matches!(bytes[idx - 1], b' ' | b'\t') {
                    return s[..idx].trim_end();
                }
            }
        }
    }
    s
}

/// Applies optional shared suite theme (`$XDG_CONFIG_HOME/wls/theme.conf` or
/// `~/.config/wls/theme.conf`) before user config if present; silently ignores `NotFound`.
fn apply_optional_suite_theme(cfg: &mut AppConfig, path: &Path) -> Result<(), String> {
    match read_bounded_config(path) {
        Ok(text) => parse_theme_str(cfg, &text, path),
        Err(ReadConfigError::Io(err)) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(format!("failed to read theme '{}': {err}", path.display())),
    }
}

/// Applies flat shared suite theme tokens (`bg`, `fg`, `accent`, `muted`, `border`) from
/// an included `theme = <path>` file (strictly depth = 1; nested `theme` directives are rejected).
fn apply_theme_file(
    cfg: &mut AppConfig,
    raw_path: &str,
    home: Option<&str>,
    line_no: usize,
) -> Result<(), String> {
    if raw_path.is_empty() {
        return Err(format!("line {line_no}: 'theme' path cannot be empty"));
    }
    let expanded = expand_tilde_with_home(raw_path, home);
    let path = Path::new(&expanded);
    let text = read_bounded_config(path)
        .map_err(|e| format!("line {line_no}: failed to read theme '{}': {e}", path.display()))?;
    parse_theme_str(cfg, &text, path)
}

/// Parses flat shared suite theme tokens with unified suite semantics: case-insensitive keys,
/// whitespace-preceded inline `#` comments (keeping `#RRGGBB`/`#RRGGBBAA`), and warn+ignore
/// on unknown suite tokens so cross-app keys never hard-fail reload.
fn parse_theme_str(cfg: &mut AppConfig, text: &str, path: &Path) -> Result<(), String> {
    for (idx, raw_line) in text.lines().enumerate() {
        let theme_line = idx + 1;
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((raw_key, raw_val)) = line.split_once('=') else {
            return Err(format!(
                "in theme '{}' line {theme_line}: expected 'key = value'",
                path.display()
            ));
        };
        let key = raw_key.trim();
        let val = unquote(strip_inline_comment(raw_val));
        let key_lower = key.to_ascii_lowercase();
        match key_lower.as_str() {
            "theme" => {
                return Err(format!(
                    "in theme '{}' line {theme_line}: nested 'theme' include is not allowed (max depth 1)",
                    path.display()
                ));
            }
            "bg" | "background" => {
                cfg.background = parse_theme_rgb(val)
                    .map_err(|e| format!("in theme '{}' line {theme_line}: {e}", path.display()))?;
            }
            "fg" | "foreground" => {
                cfg.foreground = parse_theme_rgb(val)
                    .map_err(|e| format!("in theme '{}' line {theme_line}: {e}", path.display()))?;
            }
            "accent" => {
                cfg.theme_accent = Some(
                    parse_theme_rgb(val)
                        .map_err(|e| format!("in theme '{}' line {theme_line}: {e}", path.display()))?,
                );
            }
            "muted" => {
                cfg.theme_muted = Some(
                    parse_theme_rgb(val)
                        .map_err(|e| format!("in theme '{}' line {theme_line}: {e}", path.display()))?,
                );
            }
            "border" => {
                cfg.theme_border = Some(
                    parse_theme_rgb(val)
                        .map_err(|e| format!("in theme '{}' line {theme_line}: {e}", path.display()))?,
                );
            }
            _ => {
                crate::log_warn!(
                    "in theme '{}' line {theme_line}: ignoring unknown theme key '{key}'",
                    path.display()
                );
            }
        }
    }
    Ok(())
}

fn parse_config_str_with_home(input: &str, home: Option<&str>) -> Result<AppConfig, String> {
    let mut cfg = AppConfig::default();
    parse_config_str_into(&mut cfg, input, home)?;
    cfg.apply_adaptive_palette();
    Ok(cfg)
}

fn parse_config_str_into(
    cfg: &mut AppConfig,
    input: &str,
    home: Option<&str>,
) -> Result<(), String> {
    for (idx, raw_line) in input.lines().enumerate() {
        let line_no = idx + 1;
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }

        let Some((raw_key, raw_val)) = line.split_once('=') else {
            return Err(format!("line {line_no}: expected 'key = value'"));
        };

        let key = raw_key.trim();
        let val = unquote(raw_val.trim());

        match key {
            "theme" => {
                apply_theme_file(cfg, val, home, line_no)?;
            }
            "background" | "bg" => {
                cfg.background =
                    Rgb::parse(val).map_err(|e| format!("line {line_no}: {e}"))?;
            }
            "foreground" | "fg" => {
                cfg.foreground =
                    Rgb::parse(val).map_err(|e| format!("line {line_no}: {e}"))?;
            }
            "font" => {
                if val.is_empty() {
                    return Err(format!("line {line_no}: 'font' path cannot be empty"));
                }
                cfg.font_path = Some(expand_tilde_with_home(val, home));
            }
            "font_size" => {
                let sz: f32 = val
                    .parse()
                    .map_err(|_| format!("line {line_no}: invalid font_size '{val}'"))?;
                if !sz.is_finite() || !(9.0..=42.0).contains(&sz) {
                    return Err(format!("line {line_no}: font_size must be between 9 and 42"));
                }
                cfg.font_size = sz;
            }
            "scrollback" => {
                cfg.scrollback_lines = parse_scrollback_value(val)
                    .map_err(|e| format!("line {line_no}: {e}"))?;
            }
            "padding" => {
                let pad: usize = val
                    .parse()
                    .map_err(|_| format!("line {line_no}: invalid padding '{val}'"))?;
                if pad > 64 {
                    return Err(format!("line {line_no}: padding must be <= 64"));
                }
                cfg.padding_logical = pad;
            }
            "cursor_color" => {
                cfg.cursor_color =
                    Some(Rgb::parse(val).map_err(|e| format!("line {line_no}: {e}"))?);
            }
            "cursor_style" => {
                cfg.cursor_style =
                    CursorStyle::parse(val).map_err(|e| format!("line {line_no}: {e}"))?;
            }
            "topbar" => {
                cfg.topbar = TopbarMode::parse(val)
                    .map_err(|e| format!("line {line_no}: {e}"))?;
            }
            "osc52" => {
                cfg.osc52 = parse_osc52_value(val)
                    .map_err(|e| format!("line {line_no}: {e}"))?;
            }
            _ => {
                if let Some(idx) = parse_palette_key(key) {
                    cfg.palette[idx] =
                        Rgb::parse(val).map_err(|e| format!("line {line_no}: {e}"))?;
                    cfg.explicit_palette_mask |= 1u16 << idx;
                } else {
                    return Err(format!("line {line_no}: unknown config key '{key}'"));
                }
            }
        }
    }

    Ok(())
}

fn parse_palette_key(key: &str) -> Option<usize> {
    let suffix = key.strip_prefix("color")?;
    if suffix.is_empty() || !suffix.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if suffix.len() > 1 && suffix.starts_with('0') {
        return None;
    }
    let idx: usize = suffix.parse().ok()?;
    (idx < 16).then_some(idx)
}

pub fn parse_bool_value(key: &str, raw: &str) -> Result<bool, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "on" | "true" | "yes" | "1" => Ok(true),
        "off" | "false" | "no" | "0" => Ok(false),
        _ => Err(format!(
            "invalid {key} value '{raw}' (expected 'true', 'false', 'on', 'off', 'yes', 'no', '1', or '0')"
        )),
    }
}

fn parse_osc52_value(raw: &str) -> Result<bool, String> {
    if raw.trim().eq_ignore_ascii_case("write-only") {
        return Ok(true);
    }
    parse_bool_value("osc52", raw).map_err(|_| {
        format!(
            "invalid osc52 value '{raw}' (expected 'write-only', 'on', 'off', 'true', 'false', 'yes', 'no', '1', or '0')"
        )
    })
}

pub(crate) fn expand_tilde_with_home(path: &str, home: Option<&str>) -> String {
    let Some(home) = home.map(str::trim).filter(|h| !h.is_empty()) else {
        return path.to_string();
    };
    if path == "~" {
        return home.to_string();
    }
    if let Some(rest) = path.strip_prefix("~/") {
        let rest = rest.trim_start_matches('/');
        if rest.is_empty() {
            return home.to_string();
        }
        let base = home.trim_end_matches('/');
        return if base.is_empty() {
            format!("/{rest}")
        } else {
            format!("{base}/{rest}")
        };
    }
    path.to_string()
}

pub fn parse_scrollback_value(raw: &str) -> Result<usize, String> {
    let lines: usize = raw
        .trim()
        .parse()
        .map_err(|_| format!("invalid scrollback line count '{raw}'"))?;
    if lines > MAX_SCROLLBACK_LINES {
        return Err(format!(
            "scrollback line count {lines} exceeds maximum ({MAX_SCROLLBACK_LINES})"
        ));
    }
    Ok(lines)
}

fn unquote(s: &str) -> &str {
    if s.len() >= 2
        && ((s.starts_with('"') && s.ends_with('"')) || (s.starts_with('\'') && s.ends_with('\'')))
    {
        &s[1..s.len() - 1]
    } else {
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_config_with_unquoted_hex_and_comments() {
        let doc = r##"
            # Custom wls-term config
            background = #1e1e2e
            foreground = "#cdd6f4"
            font_size = 16.5
            scrollback = 8000
            padding = 12
            font = "/usr/share/fonts/TTF/JetBrainsMonoNerdFontMono-Regular.ttf"
        "##;

        let cfg = parse_config_str(doc).expect("parse config");
        assert_eq!(cfg.background, Rgb(0x1e, 0x1e, 0x2e));
        assert_eq!(cfg.foreground, Rgb(0xcd, 0xd6, 0xf4));
        assert_eq!(cfg.font_size, 16.5);
        assert_eq!(cfg.scrollback_lines, 8000);
        assert_eq!(cfg.padding_logical, 12);
        assert_eq!(
            cfg.font_path.as_deref(),
            Some("/usr/share/fonts/TTF/JetBrainsMonoNerdFontMono-Regular.ttf")
        );
    }

    #[test]
    fn rejects_unknown_keys_and_out_of_range_values() {
        assert!(parse_config_str("mystery_option = 1").is_err());
        assert!(parse_config_str("font_size = 200").is_err());
        assert!(parse_config_str("padding = 500").is_err());
        assert!(parse_config_str("color16 = #ffffff").is_err());
        assert!(parse_config_str("color01 = #ffffff").is_err());
        assert!(parse_config_str("color = #ffffff").is_err());
        assert!(parse_config_str("color0 = not-a-color").is_err());
        assert!(parse_config_str("cursor_color = nope").is_err());
        assert!(parse_config_str("cursor_style = blinking").is_err());
        assert!(parse_config_str("topbar = maybe").is_err());
        assert!(parse_config_str("topbar = 2").is_err());
        assert!(parse_config_str("osc52 = read-write").is_err());
        assert!(parse_config_str("osc52 = read").is_err());
        assert!(parse_config_str("osc52 = maybe").is_err());
        assert!(parse_config_str("osc52 = 2").is_err());
    }

    #[test]
    fn parses_osc52_modes() {
        assert!(!AppConfig::default().osc52);
        let empty = parse_config_str("").expect("parse empty config");
        assert!(!empty.osc52);
        for enabled in ["on", "ON", "write-only", "WRITE-ONLY", "true", "True", "yes", "YES", "1"] {
            let cfg = parse_config_str(&format!("osc52 = {enabled}"))
                .unwrap_or_else(|e| panic!("expected '{enabled}' to parse: {e}"));
            assert!(cfg.osc52, "expected '{enabled}' to enable osc52");
        }
        for disabled in ["off", "OFF", "false", "False", "no", "NO", "0"] {
            let cfg = parse_config_str(&format!("osc52 = {disabled}"))
                .unwrap_or_else(|e| panic!("expected '{disabled}' to parse: {e}"));
            assert!(!cfg.osc52, "expected '{disabled}' to disable osc52");
        }
    }

    #[test]
    fn parses_palette_cursor_and_topbar_keys() {
        let doc = r##"
            color0 = #010203
            color1 = #110000
            color2 = #002200
            color3 = #333300
            color4 = #000044
            color5 = #550055
            color6 = #006666
            color7 = #777777
            color8 = #888888
            color9 = #ff1111
            color10 = #11ff11
            color11 = #ffff11
            color12 = #1111ff
            color13 = #ff11ff
            color14 = #11ffff
            color15 = white
            cursor_color = #f5e0dc
            cursor_style = beam
            topbar = off
        "##;

        let cfg = parse_config_str(doc).expect("parse palette/cursor/topbar config");
        assert_eq!(cfg.palette[0], Rgb(0x01, 0x02, 0x03));
        assert_eq!(cfg.palette[1], Rgb(0x11, 0x00, 0x00));
        assert_eq!(cfg.palette[7], Rgb(0x77, 0x77, 0x77));
        assert_eq!(cfg.palette[8], Rgb(0x88, 0x88, 0x88));
        assert_eq!(cfg.palette[14], Rgb(0x11, 0xff, 0xff));
        assert_eq!(cfg.palette[15], Rgb(0xff, 0xff, 0xff));
        assert_eq!(cfg.cursor_color, Some(Rgb(0xf5, 0xe0, 0xdc)));
        assert_eq!(cfg.cursor_style, CursorStyle::Beam);
        assert_eq!(cfg.topbar, TopbarMode::Off);

        let underline = parse_config_str("cursor_style = UNDERLINE\ntopbar = true\n")
            .expect("parse uppercase underline and true");
        assert_eq!(underline.cursor_style, CursorStyle::Underline);
        assert_eq!(underline.topbar, TopbarMode::On);

        let block_false = parse_config_str("cursor_style = block\ntopbar = false\n")
            .expect("parse block and false");
        assert_eq!(block_false.cursor_style, CursorStyle::Block);
        assert_eq!(block_false.topbar, TopbarMode::Off);

        let named_cursor = parse_config_str("cursor_color = dracula\ntopbar = ON\n")
            .expect("parse named cursor color and on");
        assert_eq!(named_cursor.cursor_color, Some(Rgb(0x28, 0x2a, 0x36)));
        assert_eq!(named_cursor.topbar, TopbarMode::On);

        for (raw, expected) in [
            ("auto", TopbarMode::Auto),
            ("AUTO", TopbarMode::Auto),
            ("yes", TopbarMode::On),
            ("1", TopbarMode::On),
            ("no", TopbarMode::Off),
            ("0", TopbarMode::Off),
        ] {
            let parsed = parse_config_str(&format!("topbar = {raw}"))
                .unwrap_or_else(|e| panic!("expected topbar={raw} to parse: {e}"));
            assert_eq!(parsed.topbar, expected);
        }

        // TopbarMode::is_shown honors SSD negotiation only in Auto mode.
        assert!(TopbarMode::Auto.is_shown(false));
        assert!(!TopbarMode::Auto.is_shown(true));
        assert!(TopbarMode::On.is_shown(false));
        assert!(TopbarMode::On.is_shown(true));
        assert!(!TopbarMode::Off.is_shown(false));
        assert!(!TopbarMode::Off.is_shown(true));
    }

    #[test]
    fn expands_tilde_in_font_path() {
        let cfg = parse_config_str_with_home(
            "font = ~/.local/share/fonts/MyFont.ttf",
            Some("/home/alice"),
        )
        .expect("parse tilde font");
        assert_eq!(
            cfg.font_path.as_deref(),
            Some("/home/alice/.local/share/fonts/MyFont.ttf")
        );

        let exact = parse_config_str_with_home("font = ~", Some("/home/alice/"))
            .expect("parse exact tilde");
        assert_eq!(exact.font_path.as_deref(), Some("/home/alice/"));

        let trailing_slash = parse_config_str_with_home(
            "font = \"~/.local/share/fonts/MyFont.ttf\"",
            Some("/home/alice/"),
        )
        .expect("parse quoted tilde with trailing slash home");
        assert_eq!(
            trailing_slash.font_path.as_deref(),
            Some("/home/alice/.local/share/fonts/MyFont.ttf")
        );

        let other_user =
            parse_config_str_with_home("font = ~bob/MyFont.ttf", Some("/home/alice"))
                .expect("leave ~user unchanged");
        assert_eq!(other_user.font_path.as_deref(), Some("~bob/MyFont.ttf"));

        let no_home =
            parse_config_str_with_home("font = ~/.local/share/fonts/MyFont.ttf", None)
                .expect("fallback without HOME");
        assert_eq!(
            no_home.font_path.as_deref(),
            Some("~/.local/share/fonts/MyFont.ttf")
        );
    }

    #[test]
    fn rejects_nan_and_inf_font_sizes() {
        for raw in ["NaN", "nan", "inf", "+inf", "-inf", "infinity", "-infinity"] {
            assert!(
                parse_config_str(&format!("font_size = {raw}")).is_err(),
                "expected '{raw}' to be rejected"
            );
        }
    }

    struct TempPathGuard(PathBuf);

    impl Drop for TempPathGuard {
        fn drop(&mut self) {
            if self.0.is_dir() {
                let _ = std::fs::remove_dir_all(&self.0);
            } else {
                let _ = std::fs::remove_file(&self.0);
            }
        }
    }

    fn unique_temp_path(label: &str) -> TempPathGuard {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = env::temp_dir().join(format!(
            "wls-term-config-test-{}-{}-{label}",
            std::process::id(),
            id
        ));
        TempPathGuard(path)
    }

    #[test]
    fn rejects_oversized_config_file() {
        let guard = unique_temp_path("oversized.conf");
        let oversized = vec![b'#'; (MAX_CONFIG_FILE_BYTES + 1) as usize];
        std::fs::write(&guard.0, oversized).expect("write oversized config");

        let err = load_config_file(Some(&guard.0)).expect_err("expected size limit error");
        assert!(
            err.contains("exceeds"),
            "expected size limit message, got: {err}"
        );
    }

    #[test]
    fn rejects_non_regular_directory_config() {
        let guard = unique_temp_path("dir");
        std::fs::create_dir(&guard.0).expect("create temp dir");

        let err = load_config_file(Some(&guard.0)).expect_err("expected non-regular file error");
        assert!(
            err.contains("not a regular file"),
            "expected non-regular file message, got: {err}"
        );

        // Optional default-config loading must also surface non-NotFound errors (such as a directory).
        let opt_err = load_optional_config_file(&guard.0)
            .expect_err("expected optional loader to surface directory error");
        assert!(
            opt_err.contains("not a regular file"),
            "expected non-regular file message, got: {opt_err}"
        );
    }

    #[test]
    fn optional_loader_ignores_only_not_found_and_surfaces_permission_errors() {
        use std::os::unix::fs::PermissionsExt;

        let missing = unique_temp_path("does-not-exist.conf");
        let cfg = load_optional_config_file(&missing.0).expect("missing default config is ok");
        assert_eq!(cfg, AppConfig::default());

        let unreadable = unique_temp_path("unreadable.conf");
        std::fs::write(&unreadable.0, "padding = 12\n").expect("write temp config");
        std::fs::set_permissions(&unreadable.0, std::fs::Permissions::from_mode(0o000))
            .expect("chmod 000");

        // Skip permission assertion only if running with root/CAP_DAC_OVERRIDE.
        let open_res = std::fs::File::open(&unreadable.0);
        if open_res.is_err() {
            let err = load_optional_config_file(&unreadable.0)
                .expect_err("expected permission error to be surfaced");
            assert!(
                err.contains("failed to read config"),
                "expected read error message, got: {err}"
            );
        }

        let _ = std::fs::set_permissions(&unreadable.0, std::fs::Permissions::from_mode(0o644));
    }

    #[test]
    fn rejects_fifo_config_without_blocking() {
        let guard = unique_temp_path("fifo.conf");
        let status = std::process::Command::new("mkfifo")
            .arg(&guard.0)
            .status();
        let Ok(status) = status else {
            return;
        };
        if !status.success() {
            return;
        }

        let err = load_config_file(Some(&guard.0)).expect_err("expected FIFO config to be rejected");
        assert!(
            err.contains("not a regular file"),
            "expected non-regular file message for FIFO, got: {err}"
        );
    }

    #[test]
    fn default_config_path_requires_absolute_xdg_config_home() {
        assert_eq!(
            default_config_candidates_from(Some("/etc/xdg/custom"), Some("/home/alice")),
            Some([
                PathBuf::from("/etc/xdg/custom/wls-term/config"),
                PathBuf::from("/etc/xdg/custom/wls-term/config.conf"),
            ])
        );

        for rel in ["./evil", "relative/dir", "../escape", "   ", ""] {
            assert_eq!(
                default_config_candidates_from(Some(rel), Some("/home/alice")),
                Some([
                    PathBuf::from("/home/alice/.config/wls-term/config"),
                    PathBuf::from("/home/alice/.config/wls-term/config.conf"),
                ]),
                "expected relative/empty XDG_CONFIG_HOME '{rel}' to fall back to $HOME/.config"
            );
        }

        assert_eq!(default_config_candidates_from(Some("./evil"), None), None);
    }

    #[test]
    fn env_config_and_config_conf_fallback_precedence() {
        let dir = unique_temp_path("xdg-root");
        let term_dir = dir.0.join("wls-term");
        std::fs::create_dir_all(&term_dir).expect("create xdg wls-term dir");

        // Fallback to config.conf when config is absent.
        let conf_file = term_dir.join("config.conf");
        std::fs::write(&conf_file, "padding = 18\ntopbar = off\n").expect("write config.conf");
        let (cfg, src) = load_config_with_env(None, None, dir.0.to_str(), None)
            .expect("load fallback config.conf");
        assert_eq!(cfg.padding_logical, 18);
        assert_eq!(cfg.topbar, TopbarMode::Off);
        assert_eq!(src.as_deref(), Some(conf_file.as_path()));

        // Primary config takes precedence over config.conf when both exist.
        let primary_file = term_dir.join("config");
        std::fs::write(&primary_file, "padding = 6\ntopbar = on\n").expect("write config");
        let (cfg2, src2) =
            load_config_with_env(None, None, dir.0.to_str(), None).expect("load primary config");
        assert_eq!(cfg2.padding_logical, 6);
        assert_eq!(cfg2.topbar, TopbarMode::On);
        assert_eq!(src2.as_deref(), Some(primary_file.as_path()));

        // WLS_TERM_CONFIG overrides default XDG lookup.
        let env_file = unique_temp_path("env.conf");
        std::fs::write(&env_file.0, "padding = 24\n").expect("write env config");
        let (cfg3, src3) = load_config_with_env(None, env_file.0.to_str(), dir.0.to_str(), None)
            .expect("load WLS_TERM_CONFIG");
        assert_eq!(cfg3.padding_logical, 24);
        assert_eq!(src3.as_deref(), Some(env_file.0.as_path()));

        // Explicit -c overrides WLS_TERM_CONFIG.
        let (cfg4, src4) = load_config_with_env(
            Some(&conf_file),
            env_file.0.to_str(),
            dir.0.to_str(),
            None,
        )
        .expect("explicit path overrides WLS_TERM_CONFIG");
        assert_eq!(cfg4.padding_logical, 18);
        assert_eq!(src4.as_deref(), Some(conf_file.as_path()));
    }

    #[test]
    fn cli_overrides_preserve_flags_across_reloads() {
        let mut cfg = parse_config_str("osc52 = write-only\ntopbar = on\nbackground = #000000\nscrollback = 1000\n")
            .expect("parse reloaded config");
        let overrides = CliOverrides {
            osc52: Some(false),
            topbar: Some(TopbarMode::Off),
            background: Some(Rgb(0x11, 0x22, 0x33)),
            foreground: Some(Rgb(0xEE, 0xEE, 0xEE)),
            scrollback_lines: Some(5000),
            font_path: Some("/tmp/cli.ttf".to_string()),
            font_size: Some(18.0),
            padding_logical: Some(16),
            cursor_style: Some(CursorStyle::Beam),
            cursor_color: Some(Rgb(0xFF, 0x00, 0x00)),
        };
        overrides.apply_to(&mut cfg);
        assert!(!cfg.osc52);
        assert_eq!(cfg.topbar, TopbarMode::Off);
        assert_eq!(cfg.background, Rgb(0x11, 0x22, 0x33));
        assert_eq!(cfg.foreground, Rgb(0xEE, 0xEE, 0xEE));
        assert_eq!(cfg.scrollback_lines, 5000);
        assert_eq!(cfg.font_path.as_deref(), Some("/tmp/cli.ttf"));
        assert_eq!(cfg.font_size, 18.0);
        assert_eq!(cfg.padding_logical, 16);
        assert_eq!(cfg.cursor_style, CursorStyle::Beam);
        assert_eq!(cfg.cursor_color, Some(Rgb(0xFF, 0x00, 0x00)));
    }

    #[test]
    fn theme_include_applies_tokens_honors_override_order_and_blocks_nesting() {
        let dir = unique_temp_path("theme-dir");
        std::fs::create_dir_all(&dir.0).expect("create temp theme dir");
        let theme_file = dir.0.join("theme.conf");
        std::fs::write(
            &theme_file,
            "# Shared suite theme\nbg = #F4F6FA\nfg = #1E2430\naccent = #2A6FD9FF\nmuted = #5C677D\nborder = #CBD3E1\n",
        )
        .expect("write theme.conf");

        // 1) Theme tokens apply and explicit keys AFTER `theme = ...` override theme values.
        let cfg_str = format!(
            "theme = {}\nforeground = #112233\n",
            theme_file.display()
        );
        let mut cfg = parse_config_str_with_home(&cfg_str, None).expect("parse with theme");
        assert_eq!(cfg.background, Rgb(0xF4, 0xF6, 0xFA));
        assert_eq!(cfg.foreground, Rgb(0x11, 0x22, 0x33));
        assert_eq!(cfg.theme_accent, Some(Rgb(0x2A, 0x6F, 0xD9)));
        assert_eq!(cfg.theme_muted, Some(Rgb(0x5C, 0x67, 0x7D)));
        assert_eq!(cfg.theme_border, Some(Rgb(0xCB, 0xD3, 0xE1)));

        // 2) CLI overrides still win over included theme tokens (e.g. on SIGUSR1 reload).
        let overrides = CliOverrides {
            background: Some(Rgb(0x00, 0x00, 0x00)),
            osc52: Some(false),
            ..CliOverrides::default()
        };
        overrides.apply_to(&mut cfg);
        assert_eq!(cfg.background, Rgb(0x00, 0x00, 0x00));
        assert!(!cfg.osc52);

        // 3) Tilde expansion works for `theme = ~/theme.conf`.
        let tilde_cfg =
            parse_config_str_with_home("theme = ~/theme.conf\n", dir.0.to_str())
                .expect("parse tilde theme");
        assert_eq!(tilde_cfg.background, Rgb(0xF4, 0xF6, 0xFA));
        assert_eq!(tilde_cfg.foreground, Rgb(0x1E, 0x24, 0x30));

        // 4) Nested `theme = ...` inside a theme file is rejected (max depth 1).
        let nested_theme = dir.0.join("nested.conf");
        std::fs::write(&nested_theme, format!("theme = {}\n", theme_file.display()))
            .expect("write nested theme");
        let err = parse_config_str_with_home(
            &format!("theme = {}\n", nested_theme.display()),
            None,
        )
        .expect_err("nested theme include must fail");
        assert!(err.contains("max depth 1"), "unexpected error: {err}");

        // 5) Missing theme file returns an error (triggering atomic rollback / check-config exit 1).
        assert!(parse_config_str_with_home("theme = /nonexistent/wls-theme.conf\n", None).is_err());

        // 6) 8-char preset "charcoal" parses cleanly, while invalid 8-char hex suffixes are rejected.
        assert_eq!(parse_theme_rgb("charcoal"), Rgb::parse("charcoal"));
        assert_eq!(parse_theme_rgb("#14171eFF"), Ok(Rgb(0x14, 0x17, 0x1E)));
        assert!(parse_theme_rgb("#14171eZZ").is_err());
    }

    #[test]
    fn theme_parser_supports_case_insensitive_keys_unknown_suite_tokens_and_inline_comments() {
        let dir = unique_temp_path("theme-unified");
        std::fs::create_dir_all(&dir.0).expect("mkdir");
        let theme_file = dir.0.join("theme.conf");
        std::fs::write(
            &theme_file,
            "\
# Suite theme with mixed case, inline comments, and cross-app tokens
BG = #F4F6FA   # light canvas
Foreground = \"#1E2430\" # ink text
ACCENT = #2A6FD9FF\t# alpha-suffixed accent
Muted = #5C677D # muted label
BORDER = #CBD3E1
urgent = #D20F39 # wls-topbar / wls-wm token (warn + ignore)
hover_bg = #00000018
",
        )
        .expect("write unified theme");

        let cfg = parse_config_str_with_home(&format!("theme = {}\n", theme_file.display()), None)
            .expect("unified theme must parse without failing on unknown suite keys");
        assert_eq!(cfg.background, Rgb(0xF4, 0xF6, 0xFA));
        assert_eq!(cfg.foreground, Rgb(0x1E, 0x24, 0x30));
        assert_eq!(cfg.theme_accent, Some(Rgb(0x2A, 0x6F, 0xD9)));
        assert_eq!(cfg.theme_muted, Some(Rgb(0x5C, 0x67, 0x7D)));
        assert_eq!(cfg.theme_border, Some(Rgb(0xCB, 0xD3, 0xE1)));
        // Light background auto-selects high-contrast ANSI_16_LIGHT palette.
        assert_eq!(cfg.palette, ANSI_16_LIGHT);

        // Uppercase nested THEME include is still rejected (max depth 1).
        let nested = dir.0.join("nested-upper.conf");
        std::fs::write(&nested, format!("THEME = {}\n", theme_file.display())).expect("write");
        assert!(parse_config_str_with_home(&format!("theme = {}\n", nested.display()), None).is_err());
    }

    #[test]
    fn auto_loads_optional_suite_theme_before_user_config_and_adapts_palette() {
        let xdg = unique_temp_path("xdg-autotheme");
        let wls_dir = xdg.0.join("wls");
        let term_dir = xdg.0.join("wls-term");
        std::fs::create_dir_all(&wls_dir).expect("mkdir wls");
        std::fs::create_dir_all(&term_dir).expect("mkdir wls-term");

        std::fs::write(
            wls_dir.join("theme.conf"),
            "bg = #F4F6FA\nfg = #1E2430\naccent = #2A6FD9\n",
        )
        .expect("write theme.conf");

        // 1) With no user wls-term config, wls/theme.conf applies out of the box + ANSI_16_LIGHT.
        let (cfg_no_user, src_none) =
            load_config_with_env(None, None, xdg.0.to_str(), None).expect("load auto theme");
        assert_eq!(src_none, None);
        assert_eq!(cfg_no_user.background, Rgb(0xF4, 0xF6, 0xFA));
        assert_eq!(cfg_no_user.foreground, Rgb(0x1E, 0x24, 0x30));
        assert_eq!(cfg_no_user.theme_accent, Some(Rgb(0x2A, 0x6F, 0xD9)));
        assert_eq!(cfg_no_user.palette, ANSI_16_LIGHT);

        // 2) User config without color overrides keeps auto-loaded theme + custom color1 only.
        std::fs::write(term_dir.join("config"), "font_size = 17.0\ncolor1 = #AA0000\n")
            .expect("write user config");
        let (mut cfg_with_user, src_user) =
            load_config_with_env(None, None, xdg.0.to_str(), None).expect("load with user config");
        assert!(src_user.is_some());
        assert_eq!(cfg_with_user.font_size, 17.0);
        assert_eq!(cfg_with_user.background, Rgb(0xF4, 0xF6, 0xFA));
        assert_eq!(cfg_with_user.palette[1], Rgb(0xAA, 0x00, 0x00));
        assert_eq!(cfg_with_user.palette[4], ANSI_16_LIGHT[4]);

        // 3) CLI --bg override to dark switches unconfigured slots back to ANSI_16 while preserving color1.
        let overrides = CliOverrides {
            background: Some(Rgb(0x14, 0x17, 0x1E)),
            ..CliOverrides::default()
        };
        overrides.apply_to(&mut cfg_with_user);
        assert_eq!(cfg_with_user.palette[1], Rgb(0xAA, 0x00, 0x00));
        assert_eq!(cfg_with_user.palette[4], ANSI_16[4]);

        // 4) User config with explicit dark background overrides auto-loaded light theme.
        std::fs::write(
            term_dir.join("config"),
            "background = #14171E\nforeground = #DCE3F0\n",
        )
        .expect("write overriding user config");
        let (cfg_override, _) =
            load_config_with_env(None, None, xdg.0.to_str(), None).expect("load override");
        assert_eq!(cfg_override.background, Rgb(0x14, 0x17, 0x1E));
        assert_eq!(cfg_override.foreground, Rgb(0xDC, 0xE3, 0xF0));
        assert_eq!(cfg_override.palette, ANSI_16);
    }
}
