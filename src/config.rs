use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::model::{
    Action, HoldLayer, KeyCombo, KeybindRule, LayerBinding, LogicalKey, Modifiers, Profile,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppConfig {
    #[serde(default = "default_true")]
    pub global_enabled: bool,
    #[serde(default)]
    pub start_minimized: bool,
    #[serde(default = "default_true")]
    pub osd_enabled: bool,
    #[serde(default)]
    pub profiles: Vec<Profile>,
    #[serde(default)]
    pub layers: Vec<HoldLayer>,
    /// Legacy v1 rules list, migrated into the default "Global" profile on load.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rules: Vec<KeybindRule>,
}

fn default_true() -> bool {
    true
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            global_enabled: true,
            start_minimized: false,
            osd_enabled: true,
            profiles: vec![Profile::new("Global", Vec::new(), Self::default_rules())],
            layers: vec![Self::default_menu_layer()],
            rules: Vec::new(),
        }
    }
}

impl AppConfig {
    pub fn default_rules() -> Vec<KeybindRule> {
        let alt = Modifiers::new(false, true, false, false);
        vec![
            KeybindRule::new(
                "Previous Track",
                KeyCombo::new(alt, LogicalKey::F1),
                KeyCombo::bare(LogicalKey::MediaPrevTrack),
            ),
            KeybindRule::new(
                "Play / Pause",
                KeyCombo::new(alt, LogicalKey::F2),
                KeyCombo::bare(LogicalKey::MediaPlayPause),
            ),
            KeybindRule::new(
                "Next Track",
                KeyCombo::new(alt, LogicalKey::F3),
                KeyCombo::bare(LogicalKey::MediaNextTrack),
            ),
            KeybindRule::new(
                "Mute / Unmute",
                KeyCombo::new(alt, LogicalKey::F5),
                KeyCombo::bare(LogicalKey::VolumeMute),
            ),
            KeybindRule::new(
                "Volume Down",
                KeyCombo::new(alt, LogicalKey::F6),
                KeyCombo::bare(LogicalKey::VolumeDown),
            ),
            KeybindRule::new(
                "Volume Up",
                KeyCombo::new(alt, LogicalKey::F7),
                KeyCombo::bare(LogicalKey::VolumeUp),
            ),
        ]
    }

    pub fn default_menu_layer() -> HoldLayer {
        let mut layer = HoldLayer::new(
            "Menu / Fn Layer",
            LogicalKey::ContextMenu,
            Some(Action::KeyCombo {
                combo: KeyCombo::bare(LogicalKey::ContextMenu),
            }),
            vec![
                LayerBinding::new(
                    "Prev Track",
                    LogicalKey::F1,
                    Action::KeyCombo {
                        combo: KeyCombo::bare(LogicalKey::MediaPrevTrack),
                    },
                ),
                LayerBinding::new(
                    "Play / Pause",
                    LogicalKey::F2,
                    Action::KeyCombo {
                        combo: KeyCombo::bare(LogicalKey::MediaPlayPause),
                    },
                ),
                LayerBinding::new(
                    "Next Track",
                    LogicalKey::F3,
                    Action::KeyCombo {
                        combo: KeyCombo::bare(LogicalKey::MediaNextTrack),
                    },
                ),
                LayerBinding::new(
                    "Mute / Unmute",
                    LogicalKey::F5,
                    Action::KeyCombo {
                        combo: KeyCombo::bare(LogicalKey::VolumeMute),
                    },
                ),
                LayerBinding::new(
                    "Volume Down",
                    LogicalKey::F6,
                    Action::KeyCombo {
                        combo: KeyCombo::bare(LogicalKey::VolumeDown),
                    },
                ),
                LayerBinding::new(
                    "Volume Up",
                    LogicalKey::F7,
                    Action::KeyCombo {
                        combo: KeyCombo::bare(LogicalKey::VolumeUp),
                    },
                ),
                LayerBinding::new(
                    "Left Arrow",
                    LogicalKey::H,
                    Action::KeyCombo {
                        combo: KeyCombo::bare(LogicalKey::ArrowLeft),
                    },
                ),
                LayerBinding::new(
                    "Down Arrow",
                    LogicalKey::J,
                    Action::KeyCombo {
                        combo: KeyCombo::bare(LogicalKey::ArrowDown),
                    },
                ),
                LayerBinding::new(
                    "Up Arrow",
                    LogicalKey::K,
                    Action::KeyCombo {
                        combo: KeyCombo::bare(LogicalKey::ArrowUp),
                    },
                ),
                LayerBinding::new(
                    "Right Arrow",
                    LogicalKey::L,
                    Action::KeyCombo {
                        combo: KeyCombo::bare(LogicalKey::ArrowRight),
                    },
                ),
            ],
        );
        layer.enabled = false;
        layer
    }

    /// Migrates v1 `rules` / `rule.target` fields into the v2 `profiles` / `action` format.
    pub fn normalize(&mut self) {
        for rule in &mut self.rules {
            rule.migrate();
        }
        for profile in &mut self.profiles {
            for rule in &mut profile.rules {
                rule.migrate();
            }
        }

        if !self.rules.is_empty() {
            let legacy = std::mem::take(&mut self.rules);
            if let Some(global) = self.profiles.iter_mut().find(|p| p.is_global()) {
                global.rules.extend(legacy);
            } else {
                self.profiles
                    .insert(0, Profile::new("Global", Vec::new(), legacy));
            }
        }

        if self.profiles.is_empty() {
            self.profiles
                .push(Profile::new("Global", Vec::new(), Self::default_rules()));
        }
    }

    /// Total rule count across all profiles.
    pub fn total_rule_count(&self) -> usize {
        self.profiles.iter().map(|p| p.rules.len()).sum()
    }

    /// Total enabled rule count across enabled profiles.
    pub fn enabled_rule_count(&self) -> usize {
        self.profiles
            .iter()
            .filter(|p| p.enabled)
            .flat_map(|p| p.rules.iter())
            .filter(|r| r.enabled)
            .count()
    }

    /// Resolves the effective active rules for a foreground app executable name.
    /// Global enabled rules form the base; any enabled matching app-specific profile
    /// overlays its enabled rules (replacing global rules with the same trigger).
    pub fn resolve_rules_for_app(
        &self,
        foreground_app: Option<&str>,
    ) -> (String, Vec<KeybindRule>) {
        let mut resolved: Vec<KeybindRule> = Vec::new();
        let mut profile_label = String::from("Global");

        for profile in self.profiles.iter().filter(|p| p.enabled && p.is_global()) {
            for rule in profile.rules.iter().filter(|r| r.enabled) {
                if let Some(existing) = resolved.iter_mut().find(|r| r.trigger == rule.trigger) {
                    *existing = rule.clone();
                } else {
                    resolved.push(rule.clone());
                }
            }
        }

        if let Some(app_name) = foreground_app {
            if let Some(matched) = self
                .profiles
                .iter()
                .find(|p| p.enabled && p.matches_app(app_name))
            {
                profile_label = matched.name.clone();
                for rule in matched.rules.iter().filter(|r| r.enabled) {
                    if let Some(existing) = resolved.iter_mut().find(|r| r.trigger == rule.trigger)
                    {
                        *existing = rule.clone();
                    } else {
                        resolved.push(rule.clone());
                    }
                }
            }
        }

        (profile_label, resolved)
    }

    /// Finds a rule by ID across all profiles.
    pub fn find_rule(&self, id: Uuid) -> Option<&KeybindRule> {
        self.profiles
            .iter()
            .flat_map(|p| p.rules.iter())
            .find(|r| r.id == id)
    }

    pub fn export_profile_toml(profile: &Profile) -> Result<String> {
        toml::to_string_pretty(profile).context("Failed to serialize profile to TOML")
    }

    pub fn import_profile_toml(raw: &str) -> Result<Profile> {
        let mut profile: Profile = toml::from_str(raw).context("Failed to parse profile TOML")?;
        // Assign fresh IDs so importing never collides with existing profiles/rules.
        profile.id = Uuid::new_v4();
        for rule in &mut profile.rules {
            rule.id = Uuid::new_v4();
            rule.migrate();
        }
        Ok(profile)
    }

    pub fn default_config_path() -> Result<PathBuf> {
        let base = dirs::config_dir().context("Could not determine OS configuration directory")?;
        Ok(base.join("hotkeys").join("config.toml"))
    }

    pub fn load() -> Result<Self> {
        let path = Self::default_config_path()?;
        if !path.exists() {
            log::info!(
                "No config found at {}; creating default config",
                path.display()
            );
            let cfg = Self::default();
            if let Err(err) = cfg.save_to_path(&path) {
                log::warn!("Failed to write initial default config: {}", err);
            }
            return Ok(cfg);
        }
        match Self::load_from_path(&path) {
            Ok(cfg) => {
                log::info!(
                    "Loaded {} profile(s), {} rule(s), {} layer(s) from {}",
                    cfg.profiles.len(),
                    cfg.total_rule_count(),
                    cfg.layers.len(),
                    path.display()
                );
                Ok(cfg)
            }
            Err(err) => {
                log::error!("Failed to load config from {}: {}", path.display(), err);
                Err(err)
            }
        }
    }

    pub fn load_from_path(path: &Path) -> Result<Self> {
        let raw = fs::read_to_string(path)
            .with_context(|| format!("Failed to read config from {}", path.display()))?;
        let mut cfg: Self = toml::from_str(&raw)
            .with_context(|| format!("Failed to parse TOML config in {}", path.display()))?;
        cfg.normalize();
        Ok(cfg)
    }

    pub fn save(&self) -> Result<()> {
        let path = Self::default_config_path()?;
        self.save_to_path(&path)?;
        log::info!(
            "Saved {} profile(s), {} rule(s), {} layer(s) to {}",
            self.profiles.len(),
            self.total_rule_count(),
            self.layers.len(),
            path.display()
        );
        Ok(())
    }

    pub fn save_to_path(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).with_context(|| {
                format!("Failed to create config directory {}", parent.display())
            })?;
        }
        let serialized =
            toml::to_string_pretty(self).context("Failed to serialize config to TOML")?;
        fs::write(path, serialized)
            .with_context(|| format!("Failed to write config to {}", path.display()))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{MacroStep, SystemCommand};

    #[test]
    fn test_default_config_roundtrip() {
        let cfg = AppConfig::default();
        assert_eq!(cfg.profiles.len(), 1);
        assert_eq!(cfg.total_rule_count(), 6);
        assert_eq!(cfg.layers.len(), 1);
        let toml_str = toml::to_string_pretty(&cfg).expect("serialize toml");
        let mut parsed: AppConfig = toml::from_str(&toml_str).expect("deserialize toml");
        parsed.normalize();
        assert_eq!(cfg, parsed);
    }

    #[test]
    fn test_save_and_load_from_temp_path() {
        let tmp_dir = std::env::temp_dir().join(format!("hotkeys_test_{}", uuid::Uuid::new_v4()));
        let cfg_path = tmp_dir.join("config.toml");

        let mut cfg = AppConfig::default();
        cfg.profiles[0].rules.push(KeybindRule::new(
            "Copy Shortcut",
            KeyCombo::new(Modifiers::new(true, true, false, false), LogicalKey::C),
            KeyCombo::new(Modifiers::new(true, false, false, false), LogicalKey::C),
        ));

        cfg.save_to_path(&cfg_path).expect("save config");
        let loaded = AppConfig::load_from_path(&cfg_path).expect("load config");
        assert_eq!(cfg, loaded);

        let _ = fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn test_legacy_v1_config_migration() {
        let legacy_toml = r#"
global_enabled = true
start_minimized = false

[[rules]]
id = "11111111-1111-4111-8111-111111111111"
name = "Play / Pause"
enabled = true

[rules.trigger]
key = "F2"
[rules.trigger.modifiers]
ctrl = false
alt = true
shift = false
meta = false

[rules.target]
key = "MediaPlayPause"
[rules.target.modifiers]
ctrl = false
alt = false
shift = false
meta = false
"#;

        let mut cfg: AppConfig = toml::from_str(legacy_toml).expect("parse legacy v1 toml");
        cfg.normalize();

        assert!(cfg.rules.is_empty());
        assert_eq!(cfg.profiles.len(), 1);
        assert_eq!(cfg.profiles[0].name, "Global");
        assert_eq!(cfg.profiles[0].rules.len(), 1);
        assert_eq!(
            cfg.profiles[0].rules[0].action,
            Action::KeyCombo {
                combo: KeyCombo::bare(LogicalKey::MediaPlayPause),
            }
        );
        assert!(cfg.profiles[0].rules[0].target.is_none());
    }

    #[test]
    fn test_per_app_profile_resolution_and_override() {
        let mut cfg = AppConfig::default();
        let alt = Modifiers::new(false, true, false, false);
        let vscode_profile = Profile::new(
            "VS Code",
            vec!["code.exe".to_string()],
            vec![
                KeybindRule::new_action(
                    "Override Alt+F2",
                    KeyCombo::new(alt, LogicalKey::F2),
                    Action::TypeText {
                        text: "console.log()".to_string(),
                    },
                ),
                KeybindRule::new_action(
                    "Open Docs",
                    KeyCombo::new(alt, LogicalKey::F8),
                    Action::OpenUrl {
                        url: "https://doc.rust-lang.org".to_string(),
                    },
                ),
            ],
        );
        cfg.profiles.push(vscode_profile);

        let (name_global, global_rules) = cfg.resolve_rules_for_app(Some("notepad.exe"));
        assert_eq!(name_global, "Global");
        assert_eq!(global_rules.len(), 6);

        let (name_code, code_rules) = cfg.resolve_rules_for_app(Some("Code.EXE"));
        assert_eq!(name_code, "VS Code");
        assert_eq!(code_rules.len(), 7);
        let overridden = code_rules
            .iter()
            .find(|r| r.trigger == KeyCombo::new(alt, LogicalKey::F2))
            .unwrap();
        assert_eq!(overridden.name, "Override Alt+F2");
    }

    #[test]
    fn test_profile_export_import_roundtrip() {
        let profile = Profile::new(
            "Coder",
            vec!["code.exe".to_string()],
            vec![KeybindRule::new_action(
                "Mic Toggle",
                KeyCombo::new(Modifiers::new(true, true, false, false), LogicalKey::M),
                Action::System {
                    command: SystemCommand::MicMute,
                },
            )],
        );
        let exported = AppConfig::export_profile_toml(&profile).expect("export");
        let imported = AppConfig::import_profile_toml(&exported).expect("import");
        assert_eq!(imported.name, profile.name);
        assert_eq!(imported.app_match, profile.app_match);
        assert_ne!(imported.id, profile.id);
        assert_eq!(imported.rules[0].action, profile.rules[0].action);
    }

    #[test]
    fn test_rich_actions_and_layers_roundtrip() {
        let mut cfg = AppConfig::default();
        let ctrl_alt = Modifiers::new(true, true, false, false);
        cfg.profiles[0].rules.push(KeybindRule::new_action(
            "Launch Term",
            KeyCombo::new(ctrl_alt, LogicalKey::T),
            Action::LaunchApp {
                command: "wt.exe".to_string(),
                args: vec!["-d".to_string(), ".".to_string()],
            },
        ));
        cfg.profiles[0].rules.push(KeybindRule::new_action(
            "Paste Macro",
            KeyCombo::new(ctrl_alt, LogicalKey::V),
            Action::Macro {
                steps: vec![
                    MacroStep::TypeText {
                        text: "hello".to_string(),
                    },
                    MacroStep::DelayMs { ms: 50 },
                    MacroStep::KeyCombo {
                        combo: KeyCombo::bare(LogicalKey::Enter),
                    },
                ],
            },
        ));

        let serialized = toml::to_string_pretty(&cfg).expect("serialize rich config");
        let mut parsed: AppConfig = toml::from_str(&serialized).expect("deserialize rich config");
        parsed.normalize();
        assert_eq!(cfg, parsed);
    }
}
