//! KDE Plasma: the color scheme in `kdeglobals`, an INI file with `r,g,b` values.

use std::path::PathBuf;

use crate::theme::color::Color;
use anyhow::{Context, anyhow};

use super::{Places, read};
use crate::theme::Base;

pub fn globals_file(places: &Places) -> PathBuf {
    places.config.join("kdeglobals")
}

pub fn load(places: &Places) -> anyhow::Result<(Base, String)> {
    let path = globals_file(places);
    let text = read(&path)?;
    let base = parse(&text).with_context(|| path.display().to_string())?;
    let name = value(&text, "General", "ColorScheme").unwrap_or_else(|| "KDE Plasma".into());
    Ok((base, name))
}

fn value(text: &str, group: &str, key: &str) -> Option<String> {
    let mut inside = false;
    for line in text.lines().map(str::trim) {
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            inside = name == group;
        } else if inside
            && let Some((k, v)) = line.split_once('=')
            && k.trim() == key
        {
            return Some(v.trim().to_string());
        }
    }
    None
}

fn rgb(v: &str) -> Option<Color> {
    let mut parts = v.split(',').map(|p| p.trim().parse::<u8>());
    let (r, g, b) = (
        parts.next()?.ok()?,
        parts.next()?.ok()?,
        parts.next()?.ok()?,
    );
    Some(Color::from_rgb8(r, g, b))
}

pub fn parse(text: &str) -> anyhow::Result<Base> {
    let color = |group: &str, key: &str| value(text, group, key).and_then(|v| rgb(&v));
    let need = |group: &str, key: &str| {
        color(group, key).ok_or_else(|| anyhow!("no `{key}` in [{group}]"))
    };
    let bg = need("Colors:Window", "BackgroundNormal")?;
    let text = need("Colors:Window", "ForegroundNormal")?;
    let accent = match color("General", "AccentColor") {
        Some(accent) => accent,
        None => need("Colors:Selection", "BackgroundNormal")?,
    };
    let mut base = Base::new(bg, text, accent);
    base.surface = color("Colors:View", "BackgroundNormal");
    base.muted = color("Colors:View", "ForegroundInactive");
    base.danger = color("Colors:View", "ForegroundNegative");
    base.success = color("Colors:View", "ForegroundPositive");
    Ok(base)
}

#[cfg(test)]
mod tests {
    use super::*;

    const BREEZE_DARK: &str = "[ColorEffects:Disabled]
Color=56,56,56

[Colors:View]
BackgroundNormal=20,22,24
ForegroundInactive=161,169,177
ForegroundNegative=218,68,83
ForegroundPositive=39,174,96

[Colors:Selection]
BackgroundNormal=61,174,233

[Colors:Window]
BackgroundNormal=32,35,38
ForegroundNormal=252,252,252

[General]
ColorScheme=BreezeDark
";

    #[test]
    fn reads_the_window_colors_and_the_selection_as_accent() {
        let base = parse(BREEZE_DARK).unwrap();
        assert_eq!(base.bg, Color::from_rgb8(32, 35, 38));
        assert_eq!(base.text, Color::from_rgb8(252, 252, 252));
        assert_eq!(base.accent, Color::from_rgb8(61, 174, 233));
        assert_eq!(base.surface, Some(Color::from_rgb8(20, 22, 24)));
        assert_eq!(
            value(BREEZE_DARK, "General", "ColorScheme").as_deref(),
            Some("BreezeDark")
        );
    }

    #[test]
    fn a_chosen_accent_wins_over_the_selection() {
        let text = BREEZE_DARK.replace("[General]", "[General]\nAccentColor=233,100,61");
        assert_eq!(parse(&text).unwrap().accent, Color::from_rgb8(233, 100, 61));
    }

    #[test]
    fn keys_are_read_from_their_own_group_only() {
        let e = parse("[Colors:View]\nBackgroundNormal=1,2,3\n").unwrap_err();
        assert!(e.to_string().contains("Colors:Window"), "{e}");
    }
}
