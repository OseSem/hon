//! Omarchy: `colors.toml` in the current theme, which `omarchy-theme-set` replaces by
//! moving the new theme's folder in.

use std::path::PathBuf;

use anyhow::{Context, anyhow};

use super::{Places, Watch, read};
use crate::theme::{Base, hex, palette};

fn current(places: &Places) -> PathBuf {
    places.state.join("omarchy/current")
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

pub fn watches(places: &Places) -> Vec<Watch> {
    vec![
        Watch::new(current(places), &["theme", "theme.name"]),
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
    let hued = |keys: [&str; 2], hue: f32| {
        keys.into_iter()
            .filter_map(&color)
            .find(|&c| looks_like(c, hue))
    };
    base.danger = hued(["red", "bright_red"], 0.0);
    base.success = hued(["green", "bright_green"], 130.0);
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
