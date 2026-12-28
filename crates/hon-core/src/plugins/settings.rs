//! The options a plugin declares in its manifest's `settings`, the values the user saved for
//! them, and `hon.settings`, which a plugin reads them through.
//!
//! Definitions come from the plugin, so every field is checked here. Saved values are text
//! (an option's id, or `on`/`off`), checked against the definition each time they're used: a
//! value an update made invalid reads as the default.

use std::collections::{HashMap, HashSet};

use anyhow::{anyhow, bail};
use mlua::{Lua, MetaMethod, Table, UserData, UserDataMethods, Value};

use crate::model::Named;
use crate::plugins::runtime::{display_text, raw_text};
use crate::plugins::source::valid_id;

pub const MAX_SETTINGS: usize = 32;
pub const MAX_OPTIONS: usize = 64;
/// The longest name of a list, a setting or an option, in characters.
pub const MAX_NAME: usize = 80;
/// The longest `help`, in characters.
const MAX_HELP: usize = 300;
const MAX_KEY: usize = 64;

/// A setting as the plugin declares it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingDef {
    pub id: String,
    pub name: String,
    /// Empty when the plugin gives none.
    pub help: String,
    pub kind: Kind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    Choice {
        options: Vec<Named>,
        /// The id of one of `options`.
        default: String,
    },
    Switch {
        default: bool,
    },
}

/// A setting's value: an option's id, or on or off.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SettingValue {
    Choice(String),
    Switch(bool),
}

impl std::fmt::Display for SettingValue {
    /// As it's saved, and as `hon source settings` takes it.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            SettingValue::Choice(id) => id,
            SettingValue::Switch(true) => "on",
            SettingValue::Switch(false) => "off",
        })
    }
}

/// A setting with the value it has now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Setting {
    pub def: SettingDef,
    pub value: SettingValue,
}

impl SettingDef {
    pub fn default(&self) -> SettingValue {
        match &self.kind {
            Kind::Choice { default, .. } => SettingValue::Choice(default.clone()),
            Kind::Switch { default } => SettingValue::Switch(*default),
        }
    }

    /// `text` as a value of this setting, if it is one.
    pub fn parse(&self, text: &str) -> Option<SettingValue> {
        match &self.kind {
            Kind::Choice { options, .. } => options
                .iter()
                .find(|o| o.id == text)
                .map(|o| SettingValue::Choice(o.id.clone())),
            Kind::Switch { .. } => match text {
                "on" => Some(SettingValue::Switch(true)),
                "off" => Some(SettingValue::Switch(false)),
                _ => None,
            },
        }
    }

    /// The values it takes, as `parse` reads them.
    pub fn values(&self) -> Vec<&str> {
        match &self.kind {
            Kind::Choice { options, .. } => options.iter().map(|o| o.id.as_str()).collect(),
            Kind::Switch { .. } => vec!["on", "off"],
        }
    }
}

/// Each setting with its saved value, or its default when none is saved or the saved one
/// isn't a value it takes.
pub fn resolve(defs: &[SettingDef], saved: &HashMap<String, String>) -> Vec<Setting> {
    defs.iter()
        .map(|def| Setting {
            value: saved
                .get(&def.id)
                .and_then(|text| def.parse(text))
                .unwrap_or_else(|| def.default()),
            def: def.clone(),
        })
        .collect()
}

/// The manifest's `settings`, checked.
pub(crate) fn read_settings(list: Value) -> anyhow::Result<Vec<SettingDef>> {
    let entries = entries("settings", list, MAX_SETTINGS)?;
    let mut ids = HashSet::new();
    let mut defs = Vec::new();
    for (i, t) in entries.iter().enumerate() {
        let at = format!("settings[{}]", i + 1);
        let id = text(t, &at, "id")?;
        if !valid_key(&id) {
            bail!(
                "plugin field `{at}.id` must be 1 to {MAX_KEY} lowercase letters, digits or `_`, \
                 starting with a letter"
            );
        }
        if !ids.insert(id.clone()) {
            bail!("plugin field `{at}.id` repeats the id `{id}`");
        }
        let name = name(t, &at)?;
        let help = match t.raw_get::<Value>("help")? {
            Value::Nil => String::new(),
            _ => shown(t, &at, "help", MAX_HELP)?,
        };
        let kind = match text(t, &at, "type")?.as_str() {
            "choice" => {
                let options = read_named(&format!("{at}.options"), t.raw_get("options")?)?;
                let default = text(t, &at, "default")?;
                if !options.iter().any(|o| o.id == default) {
                    bail!("plugin field `{at}.default` must be the id of one of its options");
                }
                Kind::Choice { options, default }
            }
            "switch" => match t.raw_get::<Value>("default")? {
                Value::Boolean(default) => Kind::Switch { default },
                _ => bail!("plugin field `{at}.default` must be true or false"),
            },
            _ => bail!("plugin field `{at}.type` must be \"choice\" or \"switch\""),
        };
        defs.push(SettingDef {
            id,
            name,
            help,
            kind,
        });
    }
    Ok(defs)
}

/// The manifest's `lists`, or a choice's `options`: at least one `{ id, name }`, with no id
/// twice. `field` names it in errors.
pub(crate) fn read_named_up_to(field: &str, list: Value, cap: usize) -> anyhow::Result<Vec<Named>> {
    let entries = entries(field, list, cap)?;
    if entries.is_empty() {
        bail!("plugin field `{field}` must not be empty");
    }
    let mut out: Vec<Named> = Vec::new();
    for (i, t) in entries.iter().enumerate() {
        let at = format!("{field}[{}]", i + 1);
        let id = text(t, &at, "id")?;
        if !valid_id(&id) {
            bail!(
                "plugin field `{at}.id` must be 1 to 64 lowercase letters, digits, `-` or `_`, \
                 starting with a letter or digit"
            );
        }
        if out.iter().any(|n| n.id == id) {
            bail!("plugin field `{at}.id` repeats the id `{id}`");
        }
        let name = name(t, &at)?;
        out.push(Named { id, name });
    }
    Ok(out)
}

fn read_named(field: &str, list: Value) -> anyhow::Result<Vec<Named>> {
    read_named_up_to(field, list, MAX_OPTIONS)
}

/// The tables of the list `field` holds. Read raw, so the plugin's metamethods don't run.
fn entries(field: &str, list: Value, cap: usize) -> anyhow::Result<Vec<Table>> {
    let Value::Table(list) = list else {
        bail!("plugin field `{field}` must be a list");
    };
    let len = list.raw_len();
    if len > cap {
        bail!("plugin field `{field}` has {len} entries; the limit is {cap}");
    }
    // `{ server = {...} }` has no length: say so instead of finding nothing in it.
    if len == 0 && !list.is_empty() {
        bail!("plugin field `{field}` must be a list");
    }
    (1..=len)
        .map(|i| match list.raw_get::<Value>(i)? {
            Value::Table(t) => Ok(t),
            _ => bail!("plugin field `{field}[{i}]` must be a table"),
        })
        .collect()
}

fn text(t: &Table, at: &str, key: &str) -> anyhow::Result<String> {
    match t.raw_get::<Value>(key)? {
        Value::String(s) => raw_text(&s).map_err(|e| anyhow!("plugin field `{at}.{key}`: {e}")),
        Value::Nil => bail!("plugin field `{at}` is missing `{key}`"),
        _ => bail!("plugin field `{at}.{key}` must be a string"),
    }
}

fn shown(t: &Table, at: &str, key: &str, cap: usize) -> anyhow::Result<String> {
    let s = display_text(&text(t, at, key)?);
    if s.chars().count() > cap {
        bail!("plugin field `{at}.{key}` is longer than {cap} characters");
    }
    Ok(s)
}

fn name(t: &Table, at: &str) -> anyhow::Result<String> {
    let name = shown(t, at, "name", MAX_NAME)?;
    if name.is_empty() {
        bail!("plugin field `{at}.name` must not be empty");
    }
    Ok(name)
}

/// Whether a backup's `setting` and `value` could be saved here. They're only ids, a choice's
/// option or `on`/`off`, so nothing the user typed.
pub(crate) fn valid_saved(setting: &str, value: &str) -> bool {
    valid_key(setting) && valid_id(value)
}

/// `^[a-z][a-z0-9_]{0,63}$`: what `hon.settings.<id>` can name.
fn valid_key(id: &str) -> bool {
    id.len() <= MAX_KEY
        && id.starts_with(|c: char| c.is_ascii_lowercase())
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// What `hon.settings` reads. Not there until the manifest has been read, so a read at the
/// top of the file can say why it fails.
pub(crate) struct Values(HashMap<String, SettingValue>);

impl Values {
    pub(crate) fn new(settings: &[Setting]) -> Values {
        Values(
            settings
                .iter()
                .map(|s| (s.def.id.clone(), s.value.clone()))
                .collect(),
        )
    }
}

/// `hon.settings`: the plugin's own settings by id, read-only.
pub(crate) struct Settings;

impl UserData for Settings {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_meta_method(MetaMethod::Index, |lua: &Lua, _, key: Value| {
            let Some(values) = lua.app_data_ref::<Values>() else {
                return Err(mlua::Error::runtime(
                    "hon.settings can only be read inside the plugin's functions",
                ));
            };
            let id = match &key {
                Value::String(s) => s.to_string_lossy(),
                _ => return Err(mlua::Error::runtime("hon.settings is read by setting id")),
            };
            match values.0.get(&id) {
                Some(SettingValue::Choice(option)) => lua.create_string(option).map(Value::String),
                Some(SettingValue::Switch(on)) => Ok(Value::Boolean(*on)),
                None => Err(mlua::Error::runtime(format!(
                    "the plugin declares no setting `{id}`"
                ))),
            }
        });
        methods.add_meta_method(
            MetaMethod::NewIndex,
            |_, _, _: (Value, Value)| -> mlua::Result<()> {
                Err(mlua::Error::runtime("hon.settings is read-only"))
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use crate::plugins::runtime::LibSource;
    use crate::plugins::source::{LoadOpts, PluginSource};
    use crate::sources::Source;

    const TWO: &str = r#"
        { id = "server", type = "choice", name = "Image server", help = "Try another.",
          options = { { id = "main", name = "Main" }, { id = "backup", name = "Backup" } },
          default = "main" },
        { id = "data_saver", type = "switch", name = "Smaller images", default = false },"#;

    /// A plugin with `settings`, whose search returns one result titled by the Lua `body`.
    fn load_with(
        settings: &str,
        body: &str,
        saved: &[(&str, &str)],
    ) -> anyhow::Result<PluginSource> {
        let code = format!(
            r#"return {{
                id = "t", name = "T", lang = "en", api = 2, settings = {{ {settings} }},
                search = function() return {{ {{ id = "a", url = "u", title = {body} }} }} end,
                chapters = function() return {{}} end,
                pages = function() return {{}} end,
            }}"#
        );
        let opts = LoadOpts {
            saved: saved
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            ..LoadOpts::default()
        };
        let libs = LibSource::Dir(PathBuf::from("/nonexistent"));
        PluginSource::load(&code, "t.lua", libs, opts)
    }

    async fn read(body: &str, saved: &[(&str, &str)]) -> anyhow::Result<String> {
        let source = load_with(TWO, body, saved)?;
        Ok(source.search("").await?.remove(0).title)
    }

    const BOTH: &str = r#"hon.settings.server .. " " .. tostring(hon.settings.data_saver)"#;

    #[tokio::test]
    async fn a_plugin_reads_saved_values_and_defaults() {
        assert_eq!(read(BOTH, &[]).await.unwrap(), "main false");
        let saved = [("server", "backup"), ("data_saver", "on")];
        assert_eq!(read(BOTH, &saved).await.unwrap(), "backup true");
    }

    #[tokio::test]
    async fn a_saved_value_that_is_no_longer_valid_reads_as_the_default() {
        let saved = [("server", "gone"), ("data_saver", "yes"), ("removed", "on")];
        assert_eq!(read(BOTH, &saved).await.unwrap(), "main false");
        let source = load_with(TWO, BOTH, &saved).unwrap();
        let values: Vec<String> = source
            .settings()
            .iter()
            .map(|s| format!("{}={}", s.def.id, s.value))
            .collect();
        assert_eq!(values, ["server=main", "data_saver=off"]);
    }

    #[tokio::test]
    async fn an_undeclared_setting_and_a_write_are_errors() {
        // A saved value the plugin doesn't declare isn't shown to it either.
        let err = read("hon.settings.sever", &[("sever", "x")])
            .await
            .unwrap_err();
        let err = err.to_string();
        assert!(err.contains("declares no setting `sever`"), "{err}");
        let write = "(function() hon.settings.server = 'x' end)()";
        let err = read(write, &[]).await.unwrap_err().to_string();
        assert!(err.contains("hon.settings is read-only"), "{err}");
        let err = read("(function() hon.settings = {} end)()", &[]).await;
        assert!(err.unwrap_err().to_string().contains("readonly"));
    }

    #[tokio::test]
    async fn settings_cannot_be_read_at_the_top_of_the_file() {
        let top = r#"{ id = "x", type = "switch", name = hon.settings.x, default = true }"#;
        let err = load_with(top, "''", &[]).err().unwrap().to_string();
        assert!(
            err.contains("can only be read inside the plugin's functions"),
            "{err}"
        );
    }

    #[tokio::test]
    async fn bad_definitions_stop_the_plugin_loading() {
        let switch =
            |rest: &str| format!(r#"{{ id = "a", type = "switch", name = "A", {rest} }},"#);
        let choice = |options: &str, default: &str| {
            format!(
                r#"{{ id = "a", type = "choice", name = "A", options = {options}, default = {default} }},"#
            )
        };
        let many = |n: usize| -> String {
            (0..n)
                .map(|i| {
                    format!(r#"{{ id = "a{i}", type = "switch", name = "A", default = true }},"#)
                })
                .collect()
        };
        let options: String = (0..65)
            .map(|i| format!(r#"{{ id = "o{i}", name = "O" }},"#))
            .collect();
        let one = r#"{ { id = "x", name = "X" } }"#;
        for (settings, expected) in [
            (
                "1".to_string(),
                "plugin field `settings[1]` must be a table",
            ),
            ("a = {}".into(), "plugin field `settings` must be a list"),
            ("{}".into(), "plugin field `settings[1]` is missing `id`"),
            (
                r#"{ id = 1 }"#.into(),
                "plugin field `settings[1].id` must be a string",
            ),
            (
                r#"{ id = "a" }"#.into(),
                "plugin field `settings[1]` is missing `name`",
            ),
            (
                r#"{ id = "a", name = "A", type = "text", default = "" }"#.into(),
                "plugin field `settings[1].type` must be \"choice\" or \"switch\"",
            ),
            (
                switch(""),
                "plugin field `settings[1].default` must be true or false",
            ),
            (
                switch(r#"default = "on""#),
                "plugin field `settings[1].default` must be true or false",
            ),
            (
                switch("default = true, help = 1"),
                "plugin field `settings[1].help` must be a string",
            ),
            (
                switch(r#"default = true, help = ("h"):rep(301)"#),
                "plugin field `settings[1].help` is longer than 300 characters",
            ),
            (
                format!("{0}{0}", switch("default = true")),
                "plugin field `settings[2].id` repeats the id `a`",
            ),
            (
                choice("nil", r#""x""#),
                "plugin field `settings[1].options` must be a list",
            ),
            (
                choice("{}", r#""x""#),
                "plugin field `settings[1].options` must not be empty",
            ),
            (
                choice(one, r#""y""#),
                "plugin field `settings[1].default` must be the id of one of its options",
            ),
            (
                choice(one, "nil"),
                "plugin field `settings[1]` is missing `default`",
            ),
            (
                choice(&format!("{{ {options} }}"), r#""o1""#),
                "plugin field `settings[1].options` has 65 entries; the limit is 64",
            ),
            (
                many(33),
                "plugin field `settings` has 33 entries; the limit is 32",
            ),
        ] {
            let err = load_with(&settings, "''", &[]).err().unwrap();
            assert_eq!(err.to_string(), format!("t.lua: {expected}"), "{settings}");
        }
        for bad in ["", "A", "1a", "a-b", "a b", &"a".repeat(65)] {
            let settings =
                format!(r#"{{ id = "{bad}", type = "switch", name = "A", default = true }}"#);
            let err = load_with(&settings, "''", &[]).err().unwrap().to_string();
            assert!(
                err.starts_with("t.lua: plugin field `settings[1].id` must be"),
                "{err}"
            );
        }
        assert_eq!(
            load_with(&many(32), "''", &[]).unwrap().settings().len(),
            32
        );
        assert!(load_with("", "''", &[]).unwrap().settings().is_empty());
    }

    #[tokio::test]
    async fn names_and_help_are_cleaned_for_the_screen() {
        let messy = r#"{ id = "a", type = "switch", name = " A\27[31m\n b ", help = "x\ty", default = true }"#;
        let source = load_with(messy, "''", &[]).unwrap();
        let def = &source.settings()[0].def;
        assert_eq!((&*def.name, &*def.help), ("A [31m b", "x y"));
    }
}
