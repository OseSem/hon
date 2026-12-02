//! Omarchy: `colors.toml` in the current theme, which `omarchy-theme-set` replaces by
//! moving the new theme's folder in. Omarchy 4 keeps it under `~/.local/state` with named
//! colors (`dark_background`, `red`); Omarchy 3 under `~/.config` with terminal colors
//! (`color0` to `color15`). Both read.

use std::path::PathBuf;

use anyhow::{Context, anyhow};

use super::{Places, Watch, read};
use crate::theme::{Base, hex, palette};

/// Omarchy 4's folder when it has a theme, else Omarchy 3's.
fn current(places: &Places) -> PathBuf {
    let four = places.state.join("omarchy/current");
    if four.join("theme/colors.toml").is_file() {
        return four;
    }
    places.config.join("omarchy/current")
}

pub fn colors_file(places: &Places) -> PathBuf {
    current(places).join("theme/colors.toml")
}

pub fn load(places: &Places) -> anyhow::Result<(Base, String)> {
    let path = colors_file(places);
    let mut base = parse(&read(&path)?).with_context(|| path.display().to_string())?;
    if base.light.is_none() && path.with_file_name("light.mode").exists() {
        base.light = Some(true);
    }
    let name = std::fs::read_to_string(current(places).join("theme.name")).unwrap_or_default();
    Ok((base, label(name.trim())))
}

/// Both versions' folders, not only `current`'s pick: mid-switch, with the old theme gone
/// and the new one not yet moved in, that pick is the wrong one, and a watcher started then
/// would never see the new theme arrive.
pub fn watches(places: &Places) -> Vec<Watch> {
    vec![
        Watch::new(
            places.state.join("omarchy/current"),
            &["theme", "theme.name"],
        ),
        Watch::new(
            places.config.join("omarchy/current"),
            &["theme", "theme.name"],
        ),
        Watch::new(current(places).join("theme"), &["colors.toml"]),
    ]
}

/// "Omarchy · Tokyo Night" from `tokyo-night`.
fn label(name: &str) -> String {
    if name.is_empty() {
        return "Omarchy".into();
    }
    let words: Vec<String> = name
        .split(['-', '_', ' '])
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut c = w.chars();
            c.next()
                .map(|f| f.to_uppercase().chain(c).collect())
                .unwrap_or_default()
        })
        .collect();
    format!("Omarchy · {}", words.join(" "))
}

pub fn parse(text: &str) -> anyhow::Result<Base> {
    let table: toml::Table = text.parse()?;
    let color = |key: &str| table.get(key).and_then(|v| v.as_str()).and_then(hex);
    let need = |key: &str| color(key).ok_or_else(|| anyhow!("no `{key}` color"));
    let light = table
        .get("mode")
        .and_then(|v| v.as_str())
        .map(|m| m == "light");
    let mut base = Base::new(need("background")?, need("foreground")?, need("accent")?);
    base.light = light;
    base.deep = color("dark_background");
    if light != Some(true) {
        base.surface = color("lighter_background");
        base.raised = color("selection");
    }
    base.faint = color("dark_foreground");
    // Monochrome themes fill `red` and `green` with greys, so take whichever of the plain and
    // bright one is that hue, else keep hon's.
    let hued = |keys: [&str; 4], hue: f32| {
        keys.into_iter()
            .filter_map(&color)
            .find(|&c| looks_like(c, hue))
    };
    base.danger = hued(["red", "bright_red", "color1", "color9"], 0.0);
    base.success = hued(["green", "bright_green", "color2", "color10"], 130.0);
    Ok(base)
}

/// Whether `c` is clearly a color near `hue` (in degrees), not a grey.
fn looks_like(c: iced::Color, hue: f32) -> bool {
    let (h, s, l) = palette::hsl(c);
    let off = (h - hue).abs().min(360.0 - (h - hue).abs());
    s > 0.3 && (0.15..0.85).contains(&l) && off < 45.0
}

#[cfg(test)]
pub(crate) mod tests {
    use super::super::tests::{places, put};
    use super::*;

    pub const TOKYO_NIGHT: &str = r##"mode = "dark"

accent = "#7aa2f7"
selection = "#292e42"
muted = "#414868"

background = "#1a1b26"
dark_background = "#13141c"
darker_background = "#0e0e14"
lighter_background = "#24283b"

foreground = "#a9b1d6"
dark_foreground = "#565f89"
light_foreground = "#b4bee6"
bright_foreground = "#c0caf5"

red = "#f7768e"
green = "#9ece6a"
"##;

    const LATTE: &str = r##"mode = "light"
accent = "#1e66f5"
selection = "#ccd0da"
background = "#eff1f5"
dark_background = "#e3e4e8"
lighter_background = "#dce0e8"
foreground = "#4c4f69"
dark_foreground = "#9ca0b0"
red = "#d20f39"
green = "#40a02b"
"##;

    #[test]
    fn reads_omarchys_named_colors() {
        let base = parse(TOKYO_NIGHT).unwrap();
        assert_eq!(base.bg, hex("#1a1b26").unwrap());
        assert_eq!(base.accent, hex("#7aa2f7").unwrap());
        assert_eq!(base.surface, hex("#24283b"));
        assert_eq!(base.danger, hex("#f7768e"));
        assert_eq!(base.light, Some(false));
        assert_eq!(parse(LATTE).unwrap().light, Some(true));
    }

    #[test]
    fn grey_reds_and_greens_are_passed_over() {
        // Omarchy's Solitude: red and green are greys, bright_red is the real red.
        let solitude = r##"mode = "dark"
accent = "#798186"
background = "#101315"
foreground = "#cacccc"
red = "#565d60"
green = "#9fa5a9"
bright_red = "#de6145"
bright_green = "#343d41"
"##;
        let base = parse(solitude).unwrap();
        assert_eq!(base.danger, hex("#de6145"));
        assert_eq!(base.success, None, "hon's own green, then");
        let tokyo = parse(TOKYO_NIGHT).unwrap();
        assert_eq!(tokyo.danger, hex("#f7768e"));
        assert_eq!(tokyo.success, hex("#9ece6a"));
    }

    /// Omarchy 3.8's Vantablack, as it's laid out under `~/.config`.
    const VANTABLACK_3: &str = r##"# UI Colors (extended)
accent = "#8d8d8d"
cursor = "#ffffff"
foreground = "#ffffff"
background = "#000000"
selection_foreground = "#000000"
selection_background = "#ffffff"
color0 = "#404040"
color1 = "#a4a4a4"
color2 = "#b6b6b6"
color9 = "#a4a4a4"
color10 = "#b6b6b6"
"##;

    #[test]
    fn omarchy_3s_folder_and_colors_read_too() {
        let dir = tempfile::tempdir().unwrap();
        let places = places(dir.path());
        let three = places.config.join("omarchy/current");
        put(&three.join("theme/colors.toml"), VANTABLACK_3);
        put(&three.join("theme.name"), "vantablack\n");
        assert_eq!(colors_file(&places), three.join("theme/colors.toml"));
        let (base, label) = load(&places).unwrap();
        assert_eq!(label, "Omarchy · Vantablack");
        assert_eq!(base.bg, hex("#000000").unwrap());
        assert_eq!(base.light, None);
        assert_eq!(base.danger, None, "its reds are greys");
        let palette = crate::theme::derive(&base);
        assert!(
            palette::luminance(palette.deep) < 0.01,
            "the sidebar stays black: {:?}",
            palette.deep
        );
        // Omarchy 4's folder wins once it has a theme.
        put(&colors_file_in(&places.state), TOKYO_NIGHT);
        assert_eq!(colors_file(&places), colors_file_in(&places.state));
    }

    #[test]
    fn mid_switch_the_new_theme_is_still_watched_for() {
        let dir = tempfile::tempdir().unwrap();
        let places = places(dir.path());
        // omarchy-theme-set has removed the old theme and not yet moved the new one in.
        put(
            &places.state.join("omarchy/current/next-theme/colors.toml"),
            TOKYO_NIGHT,
        );
        let current = places.state.join("omarchy/current");
        assert!(
            watches(&places)
                .iter()
                .any(|w| w.dir == current && w.names.iter().any(|n| n == "theme"))
        );
    }

    fn colors_file_in(root: &std::path::Path) -> PathBuf {
        root.join("omarchy/current/theme/colors.toml")
    }

    #[test]
    fn a_theme_without_an_accent_is_refused() {
        let e = parse("background = \"#000000\"\nforeground = \"#ffffff\"").unwrap_err();
        assert!(e.to_string().contains("accent"), "{e}");
    }

    #[test]
    fn the_label_carries_the_themes_name() {
        let dir = tempfile::tempdir().unwrap();
        let places = places(dir.path());
        put(&colors_file(&places), TOKYO_NIGHT);
        put(&current(&places).join("theme.name"), "tokyo-night\n");
        assert_eq!(load(&places).unwrap().1, "Omarchy · Tokyo Night");
    }

    #[test]
    fn the_legacy_light_marker_counts() {
        let dir = tempfile::tempdir().unwrap();
        let places = places(dir.path());
        let no_mode = LATTE.replace("mode = \"light\"\n", "");
        put(&colors_file(&places), &no_mode);
        put(&colors_file(&places).with_file_name("light.mode"), "");
        assert_eq!(load(&places).unwrap().0.light, Some(true));
    }
}
