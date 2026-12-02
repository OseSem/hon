//! hon's own `theme.toml`, beside `config.toml`: three colors needed, the rest optional. It's
//! what matugen, wallust, tinty or Stylix write through the templates in `contrib/themes`, and
//! an Omarchy `colors.toml` copied in reads too (`foreground` for `text`).

use std::path::PathBuf;

use anyhow::{Context, anyhow};

use super::{Places, read};
use crate::theme::{Base, hex};

pub const NAME: &str = "theme.toml";

pub fn path(places: &Places) -> PathBuf {
    places.hon_config.join(NAME)
}

pub fn load(places: &Places) -> anyhow::Result<(Base, String)> {
    let path = path(places);
    let table: toml::Table = read(&path)?
        .parse()
        .with_context(|| path.display().to_string())?;
    let base = parse(&table).with_context(|| path.display().to_string())?;
    let name = table
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or(NAME)
        .to_string();
    Ok((base, name))
}

fn parse(table: &toml::Table) -> anyhow::Result<Base> {
    let color = |keys: &[&str]| {
        keys.iter()
            .find_map(|k| table.get(*k).and_then(|v| v.as_str()).and_then(hex))
    };
    let need = |keys: &[&str]| color(keys).ok_or_else(|| anyhow!("no `{}` color", keys[0]));
    let mut base = Base::new(
        need(&["background", "bg"])?,
        need(&["text", "foreground"])?,
        need(&["accent"])?,
    );
    base.deep = color(&["deep"]);
    base.surface = color(&["surface"]);
    base.raised = color(&["raised"]);
    base.line = color(&["line"]);
    base.muted = color(&["muted"]);
    base.faint = color(&["faint"]);
    base.on_accent = color(&["on_accent"]);
    base.danger = color(&["danger", "red"]);
    base.success = color(&["success", "green"]);
    base.light = table
        .get("mode")
        .and_then(|v| v.as_str())
        .map(|m| m == "light");
    Ok(base)
}

#[cfg(test)]
mod tests {
    use super::super::tests::{places, put};
    use super::*;

    #[test]
    fn three_colors_are_enough() {
        let dir = tempfile::tempdir().unwrap();
        let places = places(dir.path());
        put(
            &path(&places),
            "background = \"#101418\"\ntext = \"#e0e3e8\"\naccent = \"#9ccbfb\"\n",
        );
        let (base, name) = load(&places).unwrap();
        assert_eq!(base.accent, hex("#9ccbfb").unwrap());
        assert_eq!(base.surface, None);
        assert_eq!(name, "theme.toml");
    }

    #[test]
    fn an_omarchy_file_copied_in_reads_too() {
        let table: toml::Table = super::super::omarchy::tests::TOKYO_NIGHT.parse().unwrap();
        let base = parse(&table).unwrap();
        assert_eq!(base.text, hex("#a9b1d6").unwrap());
        assert_eq!(base.light, Some(false));
    }

    #[test]
    fn a_bad_color_names_the_key() {
        let table: toml::Table = "background = \"#zzzzzz\"".parse().unwrap();
        assert!(
            parse(&table)
                .unwrap_err()
                .to_string()
                .contains("background")
        );
    }
}
