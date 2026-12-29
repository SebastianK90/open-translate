use anyhow::{Context, Result};
use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use std::{
    io::Write,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderMode {
    /// Official DeepL API; the key decides between the free and paid endpoint.
    #[serde(alias = "api_free", alias = "api_pro")]
    Api,
    Web,
    /// Google Cloud Translation (Basic, v2) with an API key.
    Google,
    /// Google Gemini through an AI Studio key: text translation and Write, no documents.
    Gemini,
    /// Azure Translator with a resource key.
    Azure,
}
impl ProviderMode {
    /// The entry in the credential store, for services that need a key.
    pub fn key_name(self) -> Option<&'static str> {
        match self {
            Self::Api => Some("deepl-api-key"),
            Self::Web => None,
            Self::Google => Some("google-cloud-api-key"),
            Self::Gemini => Some("gemini-api-key"),
            Self::Azure => Some("azure-translator-key"),
        }
    }
}
/// A fast model for new AI Studio projects; the setting takes any other model name.
pub const DEFAULT_GEMINI_MODEL: &str = "gemini-3.5-flash-lite";
/// Empty on Windows: Ctrl+C+C, which only another shortcut replaces.
pub const DEFAULT_SHORTCUT: &str = if cfg!(windows) { "" } else { "Ctrl+Alt+D" };

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkMode {
    #[default]
    Translate,
    Write,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuickModePolicy {
    #[default]
    RememberLast,
    AlwaysTranslate,
    AlwaysWrite,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuickPositionPolicy {
    #[default]
    RememberLast,
    Centered,
    MouseCursor,
}
/// Window content size in logical pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowSize {
    pub width: u32,
    pub height: u32,
}
impl WindowSize {
    pub const MAIN_MIN: Self = Self {
        width: 760,
        height: 580,
    };
    pub const QUICK_MIN: Self = Self {
        width: 492,
        height: 292,
    };
    const MAX: Self = Self {
        width: 7680,
        height: 4320,
    };
    pub fn clamp(self, min: Self) -> Self {
        Self {
            width: self.width.clamp(min.width, Self::MAX.width),
            height: self.height.clamp(min.height, Self::MAX.height),
        }
    }
    fn valid(self, min: Self) -> bool {
        self.clamp(min) == self
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedPosition {
    pub x: i32,
    pub y: i32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// The service for text translation (editor and Quick Assist).
    pub provider: ProviderMode,
    /// Write and documents follow `provider` while unset (see `write_service`).
    pub write_provider: Option<ProviderMode>,
    pub document_provider: Option<ProviderMode>,
    pub gemini_model: String,
    /// Region of the Azure Translator resource, such as "westeurope"; empty for a global one.
    pub azure_region: String,
    pub source: String,
    pub target: String,
    pub theme: String,
    pub hotkey_ms: u64,
    /// Global shortcut for the selected text, such as "Ctrl+Alt+D"; empty for none.
    pub selection_shortcut: String,
    pub history_enabled: bool,
    pub start_in_tray: bool,
    pub instance_id: uuid::Uuid,
    pub quick_mode_policy: QuickModePolicy,
    pub last_mode: WorkMode,
    pub write_language: String,
    #[serde(deserialize_with = "selected_style")]
    pub write_style: super::WritingStyle,
    pub ui_language: String,
    pub quick_position_policy: QuickPositionPolicy,
    pub quick_position: Option<SavedPosition>,
    pub main_size: WindowSize,
    pub quick_size: WindowSize,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            provider: ProviderMode::Web,
            write_provider: None,
            document_provider: None,
            gemini_model: DEFAULT_GEMINI_MODEL.into(),
            azure_region: String::new(),
            source: "AUTO".into(),
            target: "DE".into(),
            theme: "light".into(),
            hotkey_ms: 350,
            selection_shortcut: DEFAULT_SHORTCUT.into(),
            history_enabled: true,
            start_in_tray: true,
            instance_id: uuid::Uuid::new_v4(),
            quick_mode_policy: QuickModePolicy::RememberLast,
            last_mode: WorkMode::Translate,
            write_language: "DE".into(),
            write_style: super::WritingStyle::Simple,
            ui_language: "de".into(),
            quick_position_policy: QuickPositionPolicy::RememberLast,
            quick_position: None,
            main_size: WindowSize {
                width: 1140,
                height: 760,
            },
            quick_size: WindowSize {
                width: 630,
                height: 384,
            },
        }
    }
}
fn selected_style<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<super::WritingStyle, D::Error> {
    super::WritingStyle::deserialize(deserializer).map(|style| match style {
        super::WritingStyle::Default => super::WritingStyle::Simple,
        style => style,
    })
}
/// The languages of the interface.
const UI_LANGUAGES: [&str; 8] = ["en", "de", "cs", "fr", "ja", "it", "tr", "es"];
/// The system's first language that the interface has, or English.
pub fn system_ui_language() -> &'static str {
    first_ui_language(&system_languages())
}
fn first_ui_language(system: &[String]) -> &'static str {
    system
        .iter()
        .filter_map(|name| name.split(['-', '_', '.', '@']).next())
        .find_map(|code| UI_LANGUAGES.into_iter().find(|ui| *ui == code))
        .unwrap_or("en")
}
/// The languages the user prefers, best first, such as "de_DE.UTF-8" or "de-DE".
#[cfg(target_os = "linux")]
fn system_languages() -> Vec<String> {
    gtk::glib::language_names()
        .iter()
        .map(|name| name.to_string())
        .collect()
}
#[cfg(target_os = "windows")]
fn system_languages() -> Vec<String> {
    use windows_sys::Win32::Globalization::{GetUserPreferredUILanguages, MUI_LANGUAGE_NAME};
    let (mut count, mut length) = (0, 0);
    let mut names = Vec::<u16>::new();
    // The first call returns the length, the second one the names with a zero after each.
    for _ in 0..2 {
        names.resize(length as usize, 0);
        let buffer = if names.is_empty() {
            std::ptr::null_mut()
        } else {
            names.as_mut_ptr()
        };
        // SAFETY: the buffer has room for `length` characters, or is null with length 0.
        if unsafe {
            GetUserPreferredUILanguages(MUI_LANGUAGE_NAME, &mut count, buffer, &mut length)
        } == 0
        {
            return Vec::new();
        }
    }
    String::from_utf16_lossy(&names)
        .split('\0')
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .collect()
}
impl Config {
    /// Settings of a new user. A saved file without a language is German, as it was before
    /// the language could be chosen.
    fn first_start() -> Self {
        Self {
            ui_language: system_ui_language().into(),
            ..Self::default()
        }
    }
    /// Write runs on DeepL or Gemini; Google Cloud Translation and Azure have no Write.
    pub fn write_service(&self) -> ProviderMode {
        self.write_provider.unwrap_or(match self.provider {
            ProviderMode::Web => ProviderMode::Web,
            ProviderMode::Gemini => ProviderMode::Gemini,
            _ => ProviderMode::Api,
        })
    }
    /// Documents need one result per text section, which Gemini does not guarantee.
    pub fn document_service(&self) -> ProviderMode {
        self.document_provider.unwrap_or(match self.provider {
            ProviderMode::Web => ProviderMode::Web,
            ProviderMode::Google => ProviderMode::Google,
            ProviderMode::Azure => ProviderMode::Azure,
            _ => ProviderMode::Api,
        })
    }
    pub fn initial_quick_mode(&self) -> WorkMode {
        match self.quick_mode_policy {
            QuickModePolicy::RememberLast => self.last_mode,
            QuickModePolicy::AlwaysTranslate => WorkMode::Translate,
            QuickModePolicy::AlwaysWrite => WorkMode::Write,
        }
    }
    /// Translating German to German makes no sense: such a source is detected instead.
    pub fn detect_same_source(&mut self) {
        if super::same_language(&self.source, &self.target) {
            self.source = "AUTO".into();
        }
    }
    pub fn validate(&self) -> Result<()> {
        anyhow::ensure!(
            UI_LANGUAGES.contains(&self.ui_language.as_str()),
            "Invalid interface language."
        );
        anyhow::ensure!(
            super::WRITE_LANGUAGES.contains(&self.write_language.as_str()),
            "Write does not support this language."
        );
        anyhow::ensure!(
            (300..=400).contains(&self.hotkey_ms),
            "The hotkey window must be between 300 and 400 ms."
        );
        anyhow::ensure!(
            self.selection_shortcut.is_empty()
                || crate::hotkey::Shortcut::parse(&self.selection_shortcut).is_some(),
            "Invalid keyboard shortcut."
        );
        anyhow::ensure!(
            ["light", "dark", "system"].contains(&self.theme.as_str()),
            "Unknown theme."
        );
        anyhow::ensure!(
            super::LANGUAGES.contains(&self.source.as_str()),
            "Invalid source language."
        );
        anyhow::ensure!(
            self.target != "AUTO" && super::LANGUAGES.contains(&self.target.as_str()),
            "Invalid target language."
        );
        anyhow::ensure!(
            self.write_provider != Some(ProviderMode::Google),
            "Google Cloud Translation cannot be used for Write."
        );
        anyhow::ensure!(
            self.write_provider != Some(ProviderMode::Azure),
            "Azure Translator cannot be used for Write."
        );
        // Goes into a request header.
        anyhow::ensure!(
            self.azure_region.len() <= 40
                && self
                    .azure_region
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()),
            "Invalid Azure region."
        );
        anyhow::ensure!(
            self.document_provider != Some(ProviderMode::Gemini),
            "Gemini cannot be used for documents."
        );
        // The name goes into the request URL.
        anyhow::ensure!(
            (1..=64).contains(&self.gemini_model.len())
                && self
                    .gemini_model
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)),
            "Invalid Gemini model name."
        );
        anyhow::ensure!(
            self.main_size.valid(WindowSize::MAIN_MIN)
                && self.quick_size.valid(WindowSize::QUICK_MIN),
            "Invalid window size."
        );
        Ok(())
    }
}

#[derive(Clone)]
pub struct Storage {
    pub config: PathBuf,
    pub history: PathBuf,
}
impl Storage {
    pub fn discover() -> Result<Self> {
        #[cfg(debug_assertions)]
        if let Some(path) = std::env::var_os("OPEN_TRANSLATE_TEST_DIR") {
            let path = PathBuf::from(path);
            return Ok(Self {
                config: path.join("config.toml"),
                history: path.join("history.json"),
            });
        }
        let dirs = ProjectDirs::from("dev", "Local", "OpenTranslate")
            .context("User directory unavailable")?;
        let new = Self::in_dirs(&dirs);
        if let Some(old) = ProjectDirs::from("dev", "Local", "DeepLClient") {
            new.adopt(&Self::in_dirs(&old))?;
        }
        Ok(new)
    }
    fn in_dirs(dirs: &ProjectDirs) -> Self {
        Self {
            config: dirs.config_dir().join("config.toml"),
            history: dirs.data_local_dir().join("history.json"),
        }
    }
    /// Copies settings and history from before the app was renamed, once; the old files
    /// stay. A failure stops the start: going on would write defaults and never retry.
    fn adopt(&self, old: &Self) -> Result<()> {
        for (new, old) in [(&self.config, &old.config), (&self.history, &old.history)] {
            if !new.exists() && old.exists() {
                atomic_write(new, &std::fs::read(old)?)?;
            }
        }
        Ok(())
    }
    /// The interface language of a config that may be invalid otherwise; no defaults written.
    pub fn saved_ui_language(&self) -> Option<String> {
        let text = std::fs::read_to_string(&self.config).ok()?;
        let table: toml::Table = toml::from_str(&text).ok()?;
        Some(table.get("ui_language")?.as_str()?.to_owned())
    }
    pub fn load_config(&self) -> Result<Config> {
        match std::fs::read(&self.config) {
            Ok(bytes) => {
                let text = String::from_utf8(bytes).context("config.toml is invalid")?;
                let mut table: toml::Table =
                    toml::from_str(&text).context("config.toml is invalid")?;
                // Versions 0.1.53 and 0.1.54 saved their Linux default, Ctrl+Alt+O, under
                // another name. Only a combination the user chose is kept.
                if let Some(old) = table.remove("shortcut")
                    && (cfg!(windows) || old.as_str() != Some("Ctrl+Alt+O"))
                {
                    table.insert("selection_shortcut".into(), old);
                }
                let mut config: Config = table.try_into().context("config.toml is invalid")?;
                config.detect_same_source();
                config.validate()?;
                Ok(config)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let config = Config::first_start();
                self.save_config(&config)?;
                Ok(config)
            }
            Err(e) => Err(e.into()),
        }
    }
    /// Like `load_config`, but an unreadable or invalid file is moved aside and
    /// replaced with defaults, so the app still starts. Returns whether it recovered.
    pub fn load_or_recover_config(&self) -> Result<(Config, bool)> {
        match self.load_config() {
            Ok(config) => Ok((config, false)),
            // I/O failures (permissions, disk) are not fixed by replacing the file.
            Err(error) if error.downcast_ref::<std::io::Error>().is_some() => Err(error),
            Err(_) => {
                std::fs::rename(&self.config, self.config.with_extension("toml.broken"))?;
                let config = Config::first_start();
                self.save_config(&config)?;
                Ok((config, true))
            }
        }
    }
    pub fn save_config(&self, config: &Config) -> Result<()> {
        config.validate()?;
        atomic_write(&self.config, toml::to_string_pretty(config)?.as_bytes())
    }
}

pub fn atomic_write(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path.parent().context("No parent directory")?;
    std::fs::create_dir_all(parent)?;
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    temp.persist(path).map_err(|e| e.error)?;
    Ok(())
}

pub const CONFIG_RECOVERY_NOTICE: &str = "Settings were invalid and were backed up as config.toml.broken. The app is starting with default settings.";

const KEY_SERVICE: &str = "dev.local.open-translate";
/// The name keys were saved under before the app was renamed.
const OLD_KEY_SERVICE: &str = "dev.local.deepl-client";

fn connect_key_store() -> Result<()> {
    // Connected on first use, so a missing key store fails this call instead of the start.
    if keyring_core::get_default_store().is_none() {
        #[cfg(target_os = "windows")]
        let store = windows_native_keyring_store::Store::new()?;
        #[cfg(target_os = "linux")]
        let store = dbus_secret_service_keyring_store::Store::new()?;
        keyring_core::set_default_store(store);
    }
    Ok(())
}

/// The credential store entry `name` (see `ProviderMode::key_name`), with the key saved
/// under the old app name copied into it first when it has none.
pub fn key_entry(name: &str) -> Result<keyring_core::Entry> {
    connect_key_store()?;
    let entry = keyring_core::Entry::new(KEY_SERVICE, name)?;
    if matches!(entry.get_password(), Err(keyring_core::Error::NoEntry))
        && let Ok(key) = keyring_core::Entry::new(OLD_KEY_SERVICE, name)?.get_password()
    {
        entry.set_password(&key)?;
    }
    Ok(entry)
}

/// Deletes the key `name`, also under the old app name, or it would be copied again.
pub fn delete_key(name: &str) -> Result<()> {
    connect_key_store()?;
    for service in [OLD_KEY_SERVICE, KEY_SERVICE] {
        match keyring_core::Entry::new(service, name)?.delete_credential() {
            Ok(()) | Err(keyring_core::Error::NoEntry) => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_saved_source_equal_to_the_target_is_detected_again() {
        let dir = tempfile::tempdir().unwrap();
        let storage = Storage {
            config: dir.path().join("config.toml"),
            history: dir.path().join("history.json"),
        };
        for (source, expected) in [("DE", "AUTO"), ("EN-GB", "EN-GB")] {
            std::fs::write(
                &storage.config,
                format!("source = \"{source}\"\ntarget = \"DE\"\n"),
            )
            .unwrap();
            assert_eq!(storage.load_config().unwrap().source, expected);
        }
    }
    #[test]
    fn settings_and_history_of_the_old_app_name_are_copied_once() {
        let root = tempfile::tempdir().unwrap();
        let at = |dir: &str| Storage {
            config: root.path().join(dir).join("config.toml"),
            history: root.path().join(dir).join("history.json"),
        };
        let (old, new) = (at("old"), at("new"));
        new.adopt(&old).unwrap();
        assert!(!new.config.exists() && !new.history.exists());
        atomic_write(&old.config, b"theme = \"dark\"").unwrap();
        atomic_write(&old.history, b"[1]").unwrap();
        new.adopt(&old).unwrap();
        assert_eq!(new.load_config().unwrap().theme, "dark");
        assert_eq!(std::fs::read(&new.history).unwrap(), b"[1]");
        // Later changes are kept, and the old files stay for the old app.
        atomic_write(&new.history, b"[2]").unwrap();
        new.adopt(&old).unwrap();
        assert_eq!(std::fs::read(&new.history).unwrap(), b"[2]");
        assert!(old.config.exists() && old.history.exists());
    }
    #[test]
    fn keys_of_the_old_app_name_are_copied_and_stay_deleted() {
        keyring_core::set_default_store(keyring_core::mock::Store::new().unwrap());
        let old = keyring_core::Entry::new(OLD_KEY_SERVICE, "k").unwrap();
        old.set_password("secret").unwrap();
        assert_eq!(key_entry("k").unwrap().get_password().unwrap(), "secret");
        assert_eq!(old.get_password().unwrap(), "secret");
        delete_key("k").unwrap();
        assert!(key_entry("k").unwrap().get_password().is_err());
        delete_key("k").unwrap();
    }
    #[test]
    fn write_and_documents_follow_the_text_service_where_it_can_do_them() {
        let with = |provider| Config {
            provider,
            ..Config::default()
        };
        let services = |c: &Config| (c.write_service(), c.document_service());
        use ProviderMode::*;
        assert_eq!(services(&with(Api)), (Api, Api));
        assert_eq!(services(&with(Web)), (Web, Web));
        assert_eq!(services(&with(Google)), (Api, Google));
        assert_eq!(services(&with(Gemini)), (Gemini, Api));
        assert_eq!(services(&with(Azure)), (Api, Azure));
        let chosen = Config {
            write_provider: Some(Web),
            document_provider: Some(Google),
            ..with(Gemini)
        };
        assert_eq!(services(&chosen), (Web, Google));
        assert!(chosen.validate().is_ok());
        for wrong in [
            Config {
                write_provider: Some(Google),
                ..Config::default()
            },
            Config {
                document_provider: Some(Gemini),
                ..Config::default()
            },
            Config {
                write_provider: Some(Azure),
                ..Config::default()
            },
            Config {
                azure_region: "West Europe".into(),
                ..Config::default()
            },
            Config {
                gemini_model: "../v1/models".into(),
                ..Config::default()
            },
            Config {
                gemini_model: String::new(),
                ..Config::default()
            },
        ] {
            assert!(wrong.validate().is_err());
        }
        // Settings of older versions keep working and round-trip unchanged.
        let old: Config = toml::from_str("provider = \"web\"").unwrap();
        assert_eq!(services(&old), (Web, Web));
        assert_eq!(old.gemini_model, DEFAULT_GEMINI_MODEL);
        let saved: Config = toml::from_str(&toml::to_string(&chosen).unwrap()).unwrap();
        assert_eq!(services(&saved), (Web, Google));
    }
    #[test]
    #[cfg(target_os = "linux")]
    fn the_former_default_shortcut_is_replaced_but_a_chosen_one_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let store = Storage {
            config: dir.path().join("config.toml"),
            history: dir.path().join("history.json"),
        };
        for (saved, expected) in [
            ("shortcut = 'Ctrl+Alt+O'", "Ctrl+Alt+D"),
            ("shortcut = 'Super+J'", "Super+J"),
            ("shortcut = ''", ""),
            ("selection_shortcut = 'Ctrl+Alt+O'", "Ctrl+Alt+O"),
        ] {
            std::fs::write(&store.config, saved).unwrap();
            assert_eq!(store.load_config().unwrap().selection_shortcut, expected);
        }
    }
    #[test]
    fn tray_start_defaults_on_for_existing_configs_and_persists_an_opt_out() {
        for config in [
            Config::default(),
            toml::from_str::<Config>("provider = 'web'").unwrap(),
        ] {
            assert_eq!(serde_json::to_value(config).unwrap()["start_in_tray"], true);
        }
        let dir = tempfile::tempdir().unwrap();
        let store = Storage {
            config: dir.path().join("config.toml"),
            history: dir.path().join("history.json"),
        };
        let config: Config = toml::from_str("start_in_tray = false").unwrap();
        store.save_config(&config).unwrap();
        assert_eq!(
            serde_json::to_value(store.load_config().unwrap()).unwrap()["start_in_tray"],
            false
        );
    }
    #[test]
    fn legacy_free_and_pro_settings_become_the_single_api_provider() {
        for legacy in ["api_free", "api_pro", "api"] {
            let config: Config = toml::from_str(&format!("provider = '{legacy}'")).unwrap();
            assert_eq!(config.provider, ProviderMode::Api);
        }
        // New installations need no key.
        assert_eq!(Config::default().provider, ProviderMode::Web);
    }
    #[test]
    fn window_sizes_default_persist_and_reject_out_of_range_values() {
        let old: Config = toml::from_str("theme = 'dark'").unwrap();
        assert_eq!((old.main_size.width, old.quick_size.height), (1140, 384));
        let mut config = Config {
            quick_size: WindowSize {
                width: 900,
                height: 500,
            },
            ..Config::default()
        };
        let saved: Config = toml::from_str(&toml::to_string(&config).unwrap()).unwrap();
        assert_eq!(saved.quick_size, config.quick_size);
        config.main_size.width = 100;
        assert!(config.validate().is_err());
        assert_eq!(
            config.main_size.clamp(WindowSize::MAIN_MIN).width,
            WindowSize::MAIN_MIN.width
        );
    }
    #[test]
    fn invalid_config_is_backed_up_and_replaced_with_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let store = Storage {
            config: dir.path().join("config.toml"),
            history: dir.path().join("history.json"),
        };
        for broken in ["theme = 'Dark'", "future_option = true", "not toml ["] {
            std::fs::write(&store.config, broken).unwrap();
            let (config, recovered) = store.load_or_recover_config().unwrap();
            assert!(recovered, "{broken}");
            assert_eq!(config.theme, "light");
            let backup = dir.path().join("config.toml.broken");
            assert_eq!(std::fs::read_to_string(&backup).unwrap(), broken);
            assert!(store.load_config().is_ok(), "defaults were written");
        }
        assert!(!store.load_or_recover_config().unwrap().1);
        // An umlaut saved in an old Windows encoding is no valid UTF-8.
        std::fs::write(&store.config, b"# gr\xfc\xdfe").unwrap();
        assert!(store.load_or_recover_config().unwrap().1);
    }
    #[test]
    fn selected_style_defaults_to_simple_and_migrates_legacy_unselected() {
        use super::super::WritingStyle;
        assert_eq!(Config::default().write_style, WritingStyle::Simple);
        let old: Config = toml::from_str("write_style = 'default'").unwrap();
        assert_eq!(old.write_style, WritingStyle::Simple);
        for (name, expected) in [
            ("simple", WritingStyle::Simple),
            ("business", WritingStyle::Business),
            ("academic", WritingStyle::Academic),
            ("casual", WritingStyle::Casual),
        ] {
            let saved: Config = toml::from_str(&format!("write_style = '{name}'")).unwrap();
            assert_eq!(saved.write_style, expected);
            let reloaded: Config = toml::from_str(&toml::to_string(&saved).unwrap()).unwrap();
            assert_eq!(reloaded.write_style, expected);
        }
    }
    #[test]
    fn quick_placement_defaults_to_remembering_and_accepts_saved_negative_coordinates() {
        let value = serde_json::to_value(Config::default()).unwrap();
        assert_eq!(value["quick_position_policy"], "remember_last");
        let mut value = value;
        value["quick_position_policy"] = serde_json::json!("centered");
        value["quick_position"] = serde_json::json!({"x":-1500,"y":160});
        let config: Config = serde_json::from_value(value).unwrap();
        let saved = serde_json::to_value(config).unwrap();
        assert_eq!(saved["quick_position"]["x"], -1500);
    }
    #[test]
    fn old_config_migrates_and_modes_survive_restart() {
        let mut config: Config =
            toml::from_str("provider = 'web'\nsource = 'AUTO'\ntarget = 'FR'\n").unwrap();
        assert_eq!(config.initial_quick_mode(), WorkMode::Translate);
        config.last_mode = WorkMode::Write;
        let reloaded: Config = toml::from_str(&toml::to_string(&config).unwrap()).unwrap();
        assert_eq!(reloaded.initial_quick_mode(), WorkMode::Write);
        config.quick_mode_policy = QuickModePolicy::AlwaysTranslate;
        assert_eq!(config.initial_quick_mode(), WorkMode::Translate);
        config.quick_mode_policy = QuickModePolicy::AlwaysWrite;
        config.last_mode = WorkMode::Translate;
        assert_eq!(config.initial_quick_mode(), WorkMode::Write);
        config.quick_mode_policy = QuickModePolicy::RememberLast;
        assert_eq!(config.initial_quick_mode(), WorkMode::Translate);
        assert_eq!(config.target, "FR");
        assert_eq!(config.write_language, "DE");
        assert_eq!(config.ui_language, "de");
        assert_eq!(config.write_style, super::super::WritingStyle::Simple);
        config.write_style = super::super::WritingStyle::Academic;
        let saved: Config = toml::from_str(&toml::to_string(&config).unwrap()).unwrap();
        assert_eq!(saved.write_style, super::super::WritingStyle::Academic);
    }
    #[test]
    fn config_roundtrip_and_atomic_replace() {
        let dir = tempfile::tempdir().unwrap();
        let store = Storage {
            config: dir.path().join("config.toml"),
            history: dir.path().join("history.json"),
        };
        let mut c = store.load_config().unwrap();
        let id = c.instance_id;
        c.provider = ProviderMode::Web;
        store.save_config(&c).unwrap();
        assert_eq!(store.load_config().unwrap().provider, ProviderMode::Web);
        assert_eq!(store.load_config().unwrap().instance_id, id);
        c.hotkey_ms = 0;
        assert!(store.save_config(&c).is_err());
        assert!(
            !std::fs::read_to_string(store.config)
                .unwrap()
                .contains("api_key")
        );
    }
    #[test]
    fn startup_errors_find_the_ui_language_even_in_an_invalid_config() {
        let dir = tempfile::tempdir().unwrap();
        let store = Storage {
            config: dir.path().join("config.toml"),
            history: dir.path().join("history.json"),
        };
        assert_eq!(store.saved_ui_language(), None);
        std::fs::write(&store.config, "ui_language = \"fr\"\nunknown_key = 1\n").unwrap();
        assert!(store.load_config().is_err());
        assert_eq!(store.saved_ui_language().as_deref(), Some("fr"));
    }
    #[test]
    fn a_new_user_gets_the_language_of_the_system() {
        let first = |names: &[&str]| {
            first_ui_language(
                &names
                    .iter()
                    .map(|name| name.to_string())
                    .collect::<Vec<_>>(),
            )
        };
        assert_eq!(first(&["es_ES.UTF-8", "es_ES", "es", "C"]), "es");
        assert_eq!(first(&["de-AT", "en-US"]), "de");
        assert_eq!(first(&["pl_PL.UTF-8", "pl", "fr_FR", "fr", "C"]), "fr");
        assert_eq!(first(&["pl-PL"]), "en");
        assert_eq!(first(&["C"]), "en");
        assert!(!system_languages().is_empty());

        let dir = tempfile::tempdir().unwrap();
        let store = Storage {
            config: dir.path().join("config.toml"),
            history: dir.path().join("history.json"),
        };
        assert_eq!(
            store.load_config().unwrap().ui_language,
            system_ui_language()
        );
        std::fs::write(&store.config, "theme = \"dark\"\n").unwrap();
        assert_eq!(store.load_config().unwrap().ui_language, "de");
    }
    #[test]
    fn all_ui_languages_persist_and_unknown_languages_are_rejected() {
        let mut config = Config::default();
        for language in ["en", "de", "cs", "fr", "ja", "it", "tr", "es"] {
            config.ui_language = language.into();
            assert!(config.validate().is_ok());
            let loaded: Config = toml::from_str(&toml::to_string(&config).unwrap()).unwrap();
            assert_eq!(loaded.ui_language, language);
            assert_eq!(loaded.target, "DE");
        }
        config.ui_language = "unknown".into();
        assert!(config.validate().is_err());
    }
}
