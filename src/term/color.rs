use vte::Params;

/// Default terminal foreground text color (`#DCE3F0`).
pub const DEFAULT_FG: Rgb = Rgb(0xDC, 0xE3, 0xF0);
/// Default terminal background surface color (`#14171E`).
pub const DEFAULT_BG: Rgb = Rgb(0x14, 0x17, 0x1E);
/// Unified Wayland Simple suite accent color (`#7FC8FF`).
pub const ACCENT_COLOR: Rgb = Rgb(0x7F, 0xC8, 0xFF);
/// Terminal block/hollow cursor color on dark backgrounds.
pub const CURSOR_COLOR: Rgb = Rgb(0xDC, 0xE3, 0xF0);
/// Terminal block/hollow cursor color on light backgrounds.
pub const CURSOR_COLOR_DARK: Rgb = Rgb(0x28, 0x2E, 0x3C);

/// Flat top bar background color.
pub const TOPBAR_BG: Rgb = Rgb(0x0F, 0x12, 0x18);
/// Subtle 1px divider below the top bar.
pub const TOPBAR_BORDER: Rgb = Rgb(0x26, 0x2C, 0x38);
/// Top bar text color when idle at the shell (`"wls-term"`).
pub const TOPBAR_TEXT_IDLE: Rgb = Rgb(0xA6, 0xB0, 0xC4);
/// Top bar text color when a foreground command is running (e.g. `"nvim"`).
pub const TOPBAR_TEXT_ACTIVE: Rgb = ACCENT_COLOR;
/// Top bar working directory label color (subtle muted tone on the left).
pub const TOPBAR_CWD_TEXT: Rgb = Rgb(0x7D, 0x87, 0x9B);
/// Top bar scrollback offset badge color (e.g. `"[↑ 42]"`).
pub const TOPBAR_SCROLL_BADGE: Rgb = Rgb(0xF9, 0xE2, 0xAF);
/// Highlight background for mouse-selected text cells on dark backgrounds.
pub const SELECTION_BG: Rgb = Rgb(0x36, 0x41, 0x56);
/// Highlight foreground for mouse-selected text cells on dark backgrounds.
pub const SELECTION_FG: Rgb = DEFAULT_FG;
/// Highlight background for mouse-selected text cells on light backgrounds.
pub const SELECTION_BG_LIGHT: Rgb = Rgb(0xC8, 0xD8, 0xF4);
/// Highlight foreground for mouse-selected text cells on light backgrounds.
pub const SELECTION_FG_LIGHT: Rgb = Rgb(0x1E, 0x24, 0x30);

/// Returns high-contrast `(selection_fg, selection_bg)` harmonized with `default_bg`.
#[inline]
pub const fn selection_colors(default_bg: Rgb) -> (Rgb, Rgb) {
    if default_bg.is_light() {
        (SELECTION_FG_LIGHT, SELECTION_BG_LIGHT)
    } else {
        (SELECTION_FG, SELECTION_BG)
    }
}

/// 24-bit RGB color with Wayland `Argb8888` conversion and CLI color parsing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rgb(pub u8, pub u8, pub u8);

impl Rgb {
    pub const fn to_argb8888(self) -> u32 {
        0xFF00_0000 | ((self.0 as u32) << 16) | ((self.1 as u32) << 8) | (self.2 as u32)
    }

    /// Returns `true` if sRGB relative luminance exceeds `0.5` (used for light-mode adaptation).
    /// Uses pure integer `gamma ≈ 2.0` linearization (`2126*R² + 7152*G² + 722*B² > 0.5 * 10000 * 255²`,
    /// max `650_250_000 < u32::MAX`) with zero floating-point or `libm` dependencies.
    pub const fn is_light(self) -> bool {
        let r = self.0 as u32;
        let g = self.1 as u32;
        let b = self.2 as u32;
        let lin = r * r * 2126 + g * g * 7152 + b * b * 722;
        lin > 325_125_000
    }

    /// Parses a hex color (`#RRGGBB`, `RRGGBB`, `#RGB`, `RGB`) or a named preset.
    pub fn parse(input: &str) -> Result<Self, String> {
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return Err("color value cannot be empty".to_string());
        }

        if let Some(named) = parse_named_color(trimmed) {
            return Ok(named);
        }

        let hex = trimmed.strip_prefix('#').unwrap_or(trimmed);
        match hex.len() {
            6 if hex.is_ascii() => {
                let r = u8::from_str_radix(&hex[0..2], 16)
                    .map_err(|_| format!("invalid hex color '{input}'"))?;
                let g = u8::from_str_radix(&hex[2..4], 16)
                    .map_err(|_| format!("invalid hex color '{input}'"))?;
                let b = u8::from_str_radix(&hex[4..6], 16)
                    .map_err(|_| format!("invalid hex color '{input}'"))?;
                Ok(Self(r, g, b))
            }
            3 if hex.is_ascii() => {
                let r = u8::from_str_radix(&hex[0..1], 16)
                    .map_err(|_| format!("invalid short hex color '{input}'"))?;
                let g = u8::from_str_radix(&hex[1..2], 16)
                    .map_err(|_| format!("invalid short hex color '{input}'"))?;
                let b = u8::from_str_radix(&hex[2..3], 16)
                    .map_err(|_| format!("invalid short hex color '{input}'"))?;
                Ok(Self(r * 17, g * 17, b * 17))
            }
            _ => Err(format!(
                "invalid color '{input}' (expected #RRGGBB, #RGB, or preset name like 'black', 'dracula', 'nord')"
            )),
        }
    }
}

fn parse_named_color(name: &str) -> Option<Rgb> {
    match name.to_ascii_lowercase().as_str() {
        "default" => Some(DEFAULT_BG),
        "mocha" | "catppuccin" => Some(Rgb(0x18, 0x18, 0x25)),
        "black" => Some(Rgb(0x00, 0x00, 0x00)),
        "charcoal" => Some(Rgb(0x12, 0x12, 0x12)),
        "slate" => Some(Rgb(0x1e, 0x29, 0x3b)),
        "navy" => Some(Rgb(0x0a, 0x19, 0x2f)),
        "dracula" => Some(Rgb(0x28, 0x2a, 0x36)),
        "nord" => Some(Rgb(0x2e, 0x34, 0x40)),
        "gruvbox" => Some(Rgb(0x28, 0x28, 0x28)),
        "solarized-dark" => Some(Rgb(0x00, 0x2b, 0x36)),
        "solarized-light" => Some(Rgb(0xfd, 0xf6, 0xe3)),
        "white" => Some(Rgb(0xff, 0xff, 0xff)),
        _ => None,
    }
}

/// Default 16-color ANSI palette (Catppuccin Mocha inspired, with visibly distinct bright variants).
pub const ANSI_16: [Rgb; 16] = [
    Rgb(0x45, 0x47, 0x5a), // 0 Black
    Rgb(0xf3, 0x8b, 0xa8), // 1 Red
    Rgb(0xa6, 0xe3, 0xa1), // 2 Green
    Rgb(0xf9, 0xe2, 0xaf), // 3 Yellow
    Rgb(0x89, 0xb4, 0xfa), // 4 Blue
    Rgb(0xf5, 0xc2, 0xe7), // 5 Magenta
    Rgb(0x94, 0xe2, 0xd5), // 6 Cyan
    Rgb(0xba, 0xc2, 0xde), // 7 White
    Rgb(0x58, 0x5b, 0x70), // 8 Bright Black
    Rgb(0xff, 0xa4, 0xbe), // 9 Bright Red
    Rgb(0xc0, 0xf2, 0xbb), // 10 Bright Green
    Rgb(0xff, 0xf0, 0xca), // 11 Bright Yellow
    Rgb(0xa8, 0xca, 0xff), // 12 Bright Blue
    Rgb(0xff, 0xd9, 0xf5), // 13 Bright Magenta
    Rgb(0xb2, 0xf2, 0xe7), // 14 Bright Cyan
    Rgb(0xcd, 0xd6, 0xf4), // 15 Bright White
];

/// High-contrast light-mode 16-color ANSI palette (Catppuccin Latte inspired, with visibly
/// distinct bright variants) auto-selected when resolved background is light and no custom
/// palette entries are configured.
pub const ANSI_16_LIGHT: [Rgb; 16] = [
    Rgb(0x4c, 0x4f, 0x69), // 0 Black
    Rgb(0xd2, 0x0f, 0x39), // 1 Red
    Rgb(0x40, 0xa0, 0x2b), // 2 Green
    Rgb(0xdf, 0x8e, 0x1d), // 3 Yellow
    Rgb(0x1e, 0x66, 0xf5), // 4 Blue
    Rgb(0x88, 0x39, 0xef), // 5 Magenta
    Rgb(0x17, 0x92, 0x99), // 6 Cyan
    Rgb(0x6c, 0x6f, 0x85), // 7 White (muted slate for legibility on light bg)
    Rgb(0x5c, 0x60, 0x74), // 8 Bright Black (high-contrast comment gray on light bg)
    Rgb(0xe6, 0x45, 0x53), // 9 Bright Red
    Rgb(0x2f, 0x8a, 0x1e), // 10 Bright Green
    Rgb(0xc2, 0x74, 0x0a), // 11 Bright Yellow
    Rgb(0x1a, 0x53, 0xc8), // 12 Bright Blue
    Rgb(0xc4, 0x32, 0xa8), // 13 Bright Magenta
    Rgb(0x04, 0x7a, 0x82), // 14 Bright Cyan
    Rgb(0x28, 0x2e, 0x3c), // 15 Bright White (deep ink for legibility on light bg)
];

/// Parses 256-color (`38;5;N` / `38:5:N`) or 24-bit TrueColor (`38;2;R;G;B` / `38:2::R:G:B`) SGR sequences.
pub fn parse_extended_color<'a>(
    sub: &[u16],
    iter: &mut impl Iterator<Item = &'a [u16]>,
    palette: &[Rgb; 16],
) -> Option<Rgb> {
    if sub.len() >= 3 {
        return match sub[1] {
            5 => Some(ansi_256_to_rgb_with_palette(sub[2] as u8, palette)),
            2 if sub.len() >= 6 => Some(Rgb(sub[3] as u8, sub[4] as u8, sub[5] as u8)),
            2 if sub.len() == 5 => Some(Rgb(sub[2] as u8, sub[3] as u8, sub[4] as u8)),
            _ => None,
        };
    }

    let kind = iter.next()?.first().copied()?;
    match kind {
        5 => {
            let idx = iter.next()?.first().copied()?;
            Some(ansi_256_to_rgb_with_palette(idx as u8, palette))
        }
        2 => {
            let r = iter.next()?.first().copied()? as u8;
            let g = iter.next()?.first().copied()? as u8;
            let b = iter.next()?.first().copied()? as u8;
            Some(Rgb(r, g, b))
        }
        _ => None,
    }
}

/// Converts a standard 8-bit xterm color index (0..=255) into `Rgb`, using `palette` for `0..16`.
pub fn ansi_256_to_rgb_with_palette(idx: u8, palette: &[Rgb; 16]) -> Rgb {
    match idx {
        0..=15 => palette[idx as usize],
        16..=231 => {
            let c = idx - 16;
            let r = c / 36;
            let g = (c % 36) / 6;
            let b = c % 6;
            let conv = |v: u8| if v == 0 { 0 } else { 55 + v * 40 };
            Rgb(conv(r), conv(g), conv(b))
        }
        232..=255 => {
            let gray = 8 + (idx - 232) * 10;
            Rgb(gray, gray, gray)
        }
    }
}

/// Helper to read the first SGR/CSI parameter with a fallback when omitted or zero.
pub fn first_csi_param(params: &Params, default: usize) -> usize {
    params
        .iter()
        .next()
        .and_then(|p| p.first().copied())
        .map(|v| if v == 0 { default } else { v as usize })
        .unwrap_or(default)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_hex_and_named_colors() {
        assert_eq!(DEFAULT_BG, Rgb(0x14, 0x17, 0x1E));
        assert_eq!(DEFAULT_FG, Rgb(0xDC, 0xE3, 0xF0));
        assert_eq!(ACCENT_COLOR, Rgb(0x7F, 0xC8, 0xFF));
        assert_eq!(Rgb::parse("default"), Ok(DEFAULT_BG));
        assert_eq!(Rgb::parse("catppuccin"), Ok(Rgb(0x18, 0x18, 0x25)));
        assert_eq!(Rgb::parse("mocha"), Ok(Rgb(0x18, 0x18, 0x25)));
        assert_eq!(Rgb::parse("#1e1e2e"), Ok(Rgb(0x1e, 0x1e, 0x2e)));
        assert_eq!(Rgb::parse("002b36"), Ok(Rgb(0x00, 0x2b, 0x36)));
        assert_eq!(Rgb::parse("#0f8"), Ok(Rgb(0x00, 0xff, 0x88)));
        assert_eq!(Rgb::parse("dracula"), Ok(Rgb(0x28, 0x2a, 0x36)));
        assert!(Rgb::parse("#zzzzzz").is_err());
        assert!(Rgb::parse("").is_err());
    }

    #[test]
    fn light_mode_luminance_ansi_palette_and_selection_colors_are_legible() {
        assert!(Rgb(0xF4, 0xF6, 0xFA).is_light());
        assert!(Rgb(0xFD, 0xF6, 0xE3).is_light());
        assert!(Rgb(0xFF, 0xFF, 0xFF).is_light());
        assert!(!DEFAULT_BG.is_light());
        assert!(!Rgb(0x1E, 0x1E, 0x2E).is_light());
        assert!(!Rgb(0x28, 0x2A, 0x36).is_light());

        for i in 0..8 {
            assert_ne!(
                ANSI_16_LIGHT[i],
                ANSI_16_LIGHT[i + 8],
                "ANSI_16_LIGHT[{i}] and bright ANSI_16_LIGHT[{}] must be distinct",
                i + 8
            );
            assert!(
                !ANSI_16_LIGHT[i].is_light(),
                "ANSI_16_LIGHT[{i}] must be dark enough for contrast on light backgrounds"
            );
            assert!(
                !ANSI_16_LIGHT[i + 8].is_light(),
                "ANSI_16_LIGHT[{}] must be dark enough for contrast on light backgrounds",
                i + 8
            );
        }

        assert_eq!(
            selection_colors(Rgb(0xF4, 0xF6, 0xFA)),
            (SELECTION_FG_LIGHT, SELECTION_BG_LIGHT)
        );
        assert_eq!(selection_colors(DEFAULT_BG), (SELECTION_FG, SELECTION_BG));
        assert!(!SELECTION_FG_LIGHT.is_light());
        assert!(SELECTION_BG_LIGHT.is_light());
    }
}
