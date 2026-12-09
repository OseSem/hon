//! base16 and tinted-theming schemes: sixteen slots, each with its own job. Both the old flat
//! YAML (`base00: "1d2021"`) and tinted's (`palette:` block, `variant:`) read line by line,
//! so there's no YAML parser to pull in.

use std::path::Path;

use crate::theme::color::Color;
use anyhow::{Context, anyhow};

use super::read;
use crate::theme::{Base, hex};

pub fn load(path: &Path) -> anyhow::Result<(Base, String)> {
    let text = read(path)?;
    let base = parse(&text).with_context(|| path.display().to_string())?;
    let name = field(&text, "name")
        .or_else(|| field(&text, "scheme"))
        .unwrap_or_else(|| {
            path.file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default()
        });
    Ok((base, name))
}

fn field(text: &str, key: &str) -> Option<String> {
    text.lines().find_map(|line| {
        let (k, v) = line.trim().split_once(':')?;
        (k.trim() == key).then(|| v.trim().trim_matches(['"', '\'']).to_string())
    })
}

pub fn parse(text: &str) -> anyhow::Result<Base> {
    let slot = |n: usize| field(text, &format!("base{n:02X}")).and_then(|v| hex(&v));
    let need = |n: usize| slot(n).ok_or_else(|| anyhow!("no `base{n:02X}` color"));
    let bg: Color = need(0x00)?;
    let mut base = Base::new(bg, need(0x05)?, need(0x0D)?);
    base.surface = slot(0x01);
    base.raised = slot(0x02);
    base.faint = slot(0x03);
    base.muted = slot(0x04);
    base.danger = slot(0x08);
    base.success = slot(0x0B);
    base.light = field(text, "variant").map(|v| v == "light");
    Ok(base)
}

#[cfg(test)]
mod tests {
    use super::*;

    const OLD: &str = r#"scheme: "Gruvbox dark, hard"
author: "Dawid Kurek (dawikur@gmail.com)"
base00: "1d2021"
base01: "3c3836"
base02: "504945"
base03: "665c54"
base04: "bdae93"
base05: "d5c4a1"
base06: "ebdbb2"
base07: "fbf1c7"
base08: "fb4934"
base09: "fe8019"
base0A: "fabd2f"
base0B: "b8bb26"
base0C: "8ec07c"
base0D: "83a598"
base0E: "d3869b"
base0F: "d65d0e"
"#;

    const TINTED: &str = r##"system: "base16"
name: "Rosé Pine Dawn"
author: "Emilia Dunfelt"
variant: "light"
palette:
  base00: "#faf4ed"
  base01: "#fffaf3"
  base02: "#f2e9de"
  base03: "#9893a5"
  base04: "#797593"
  base05: "#575279"
  base08: "#1f1d2e"
  base0B: "#d7827e"
  base0D: "#907aa9"
"##;

    #[test]
    fn reads_the_flat_format() {
        let base = parse(OLD).unwrap();
        assert_eq!(base.bg, hex("1d2021").unwrap());
        assert_eq!(base.text, hex("d5c4a1").unwrap());
        assert_eq!(base.accent, hex("83a598").unwrap());
        assert_eq!(base.danger, hex("fb4934"));
        assert_eq!(base.light, None);
    }

    #[test]
    fn reads_tinted_themings_format() {
        let base = parse(TINTED).unwrap();
        assert_eq!(base.bg, hex("#faf4ed").unwrap());
        assert_eq!(base.light, Some(true));
        assert_eq!(field(TINTED, "name").as_deref(), Some("Rosé Pine Dawn"));
    }

    #[test]
    fn a_scheme_missing_a_slot_says_which() {
        let e = parse("base00: \"000000\"\nbase05: \"ffffff\"").unwrap_err();
        assert!(e.to_string().contains("base0D"), "{e}");
    }
}
