//! pywal, and the tools that write its `colors.json` (wallust, hellwal): colors taken from
//! the wallpaper.

use std::path::PathBuf;

use crate::theme::color::Color;
use anyhow::{Context, anyhow};

use super::{Places, read};
use crate::theme::{Base, hex, palette};

pub fn colors_file(places: &Places) -> PathBuf {
    places.cache.join("wal/colors.json")
}

pub fn load(places: &Places) -> anyhow::Result<(Base, String)> {
    let path = colors_file(places);
    let base = parse(&read(&path)?).with_context(|| path.display().to_string())?;
    Ok((base, "pywal".into()))
}

/// The wallpaper's colors are in `color1` to `color6`, but they aren't red, green and so on,
/// so danger and success stay hon's. The accent is the most colorful of them.
pub fn parse(text: &str) -> anyhow::Result<Base> {
    let json: serde_json::Value = serde_json::from_str(text)?;
    let special = |key: &str| {
        json["special"][key]
            .as_str()
            .and_then(hex)
            .ok_or_else(|| anyhow!("no `special.{key}` color"))
    };
    let bg = special("background")?;
    let text = special("foreground")?;
    let accent = (1..=6)
        .filter_map(|i| json["colors"][format!("color{i}")].as_str().and_then(hex))
        .max_by(|a, b| colorfulness(*a, bg).total_cmp(&colorfulness(*b, bg)))
        .ok_or_else(|| anyhow!("no `colors.color1` to `color6`"))?;
    Ok(Base::new(bg, text, accent))
}

/// Saturation, and how far it stands out from the background.
fn colorfulness(c: Color, bg: Color) -> f32 {
    let (_, s, l) = palette::hsl(c);
    s * (1.0 - (2.0 * l - 1.0).abs()) + palette::contrast(c, bg) / 21.0
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub const WAL: &str = r##"{
  "wallpaper": "/home/me/walls/forest.jpg",
  "alpha": "100",
  "special": { "background": "#0f1612", "foreground": "#c3c5c4", "cursor": "#c3c5c4" },
  "colors": {
    "color0": "#0f1612", "color1": "#3D5A4A", "color2": "#4F6E54", "color3": "#C08A3E",
    "color4": "#5E7F6A", "color5": "#6F8A72", "color6": "#7E9A80", "color7": "#c3c5c4",
    "color8": "#888a89", "color9": "#3D5A4A", "color10": "#4F6E54", "color11": "#C08A3E",
    "color12": "#5E7F6A", "color13": "#6F8A72", "color14": "#7E9A80", "color15": "#c3c5c4"
  }
}"##;

    #[test]
    fn the_accent_is_the_wallpapers_most_colorful_color() {
        let base = parse(WAL).unwrap();
        assert_eq!(base.bg, hex("#0f1612").unwrap());
        assert_eq!(base.accent, hex("#C08A3E").unwrap());
        assert_eq!(base.danger, None, "color1 isn't red");
    }

    #[test]
    fn a_file_without_special_colors_is_refused() {
        assert!(parse(r#"{"colors": {}}"#).is_err());
    }
}
