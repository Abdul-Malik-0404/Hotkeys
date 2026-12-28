use std::collections::HashMap;

use anyhow::Result;

use crate::backend::{FiredEvent, PlatformBackend};
use crate::config::AppConfig;
use crate::model::{Action, KeyCombo, LogicalKey};

pub struct HotkeyEngine {
    pub config: AppConfig,
    backend: Box<dyn PlatformBackend>,
    pub warnings: Vec<String>,
    pub recording_active: bool,
    pub last_triggered_rule: Option<String>,
    pub total_triggers_count: u64,
}

impl HotkeyEngine {
    pub fn new(config: AppConfig, backend: Box<dyn PlatformBackend>) -> Result<Self> {
        let mut engine = Self {
            config,
            backend,
            warnings: Vec::new(),
            recording_active: false,
            last_triggered_rule: None,
            total_triggers_count: 0,
        };
        engine.sync_backend()?;
        Ok(engine)
    }

    pub fn sync_backend(&mut self) -> Result<()> {
        let effective_enabled = self.config.global_enabled && !self.recording_active;
        let mut warnings = Self::find_config_warnings(&self.config);
        for w in &warnings {
            log::warn!("{}", w);
        }
        let backend_warnings = self.backend.apply_config(&self.config, effective_enabled)?;
        for w in backend_warnings {
            if !warnings.contains(&w) {
                warnings.push(w);
            }
        }
        self.warnings = warnings;
        log::debug!(
            "Synced backend: {} profile(s), {} rule(s), {} layer(s), effective_enabled={}, warnings={}",
            self.config.profiles.len(),
            self.config.total_rule_count(),
            self.config.layers.len(),
            effective_enabled,
            self.warnings.len()
        );
        Ok(())
    }

    pub fn set_recording_active(&mut self, active: bool) -> Result<()> {
        if self.recording_active != active {
            self.recording_active = active;
            log::debug!("Key recording mode set to {}", active);
            self.sync_backend()?;
        }
        Ok(())
    }

    pub fn poll(&mut self) -> Result<Vec<FiredEvent>> {
        if !self.config.global_enabled || self.recording_active {
            return Ok(Vec::new());
        }
        let fired = self.backend.poll_and_dispatch()?;
        for ev in &fired {
            self.total_triggers_count += 1;
            log::info!("Triggered (#{}): {}", self.total_triggers_count, ev.label);
            self.last_triggered_rule = Some(ev.label.clone());
        }
        Ok(fired)
    }

    pub fn test_action(&mut self, action: &Action) -> Result<Option<String>> {
        log::info!("Testing manual action: {}", action);
        self.backend.execute_action(action, None)
    }

    pub fn active_profile_name(&self) -> String {
        self.backend.active_profile_name()
    }

    pub fn backend_status(&self) -> String {
        self.backend.status_summary()
    }

    pub fn set_wake_sender(&mut self, tx: std::sync::mpsc::Sender<()>) {
        self.backend.set_wake_sender(tx);
    }

    pub fn find_config_warnings(config: &AppConfig) -> Vec<String> {
        let mut warnings = Vec::new();

        for profile in config.profiles.iter().filter(|p| p.enabled) {
            let mut seen: HashMap<KeyCombo, &str> = HashMap::new();
            for rule in profile.rules.iter().filter(|r| r.enabled) {
                if let Some(prev_name) = seen.insert(rule.trigger, &rule.name) {
                    warnings.push(format!(
                        "Conflict in '{}': '{}' and '{}' both use trigger '{}'",
                        profile.name, prev_name, rule.name, rule.trigger
                    ));
                }
            }
        }

        let mut seen_layers: HashMap<LogicalKey, &str> = HashMap::new();
        for layer in config.layers.iter().filter(|l| l.enabled) {
            if let Some(prev_name) = seen_layers.insert(layer.hold_key, &layer.name) {
                warnings.push(format!(
                    "Layer conflict: '{}' and '{}' both use hold key '{}'",
                    prev_name, layer.name, layer.hold_key
                ));
            }
        }

        warnings
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::MockBackend;
    use crate::model::{KeybindRule, Modifiers, Profile};
    use std::sync::{Arc, Mutex};

    struct SharedMockBackend(Arc<Mutex<MockBackend>>);

    impl PlatformBackend for SharedMockBackend {
        fn apply_config(
            &mut self,
            config: &AppConfig,
            effective_enabled: bool,
        ) -> Result<Vec<String>> {
            self.0
                .lock()
                .unwrap()
                .apply_config(config, effective_enabled)
        }

        fn poll_and_dispatch(&mut self) -> Result<Vec<FiredEvent>> {
            self.0.lock().unwrap().poll_and_dispatch()
        }

        fn execute_action(
            &mut self,
            action: &Action,
            held_trigger_mods: Option<Modifiers>,
        ) -> Result<Option<String>> {
            self.0
                .lock()
                .unwrap()
                .execute_action(action, held_trigger_mods)
        }

        fn active_profile_name(&self) -> String {
            self.0.lock().unwrap().active_profile_name()
        }

        fn status_summary(&self) -> String {
            self.0.lock().unwrap().status_summary()
        }
    }

    #[test]
    fn test_engine_dispatches_mapped_action() {
        let mock = Arc::new(Mutex::new(MockBackend::new()));
        let cfg = AppConfig::default();
        let mut engine = HotkeyEngine::new(cfg, Box::new(SharedMockBackend(mock.clone()))).unwrap();

        let alt_f2 = KeyCombo::new(Modifiers::new(false, true, false, false), LogicalKey::F2);
        mock.lock().unwrap().simulate_user_hotkey(alt_f2);

        let fired = engine.poll().unwrap();
        assert_eq!(fired.len(), 1);
        assert_eq!(engine.total_triggers_count, 1);

        let emitted = &mock.lock().unwrap().emitted_actions;
        assert_eq!(emitted.len(), 1);
        assert_eq!(
            emitted[0],
            Action::KeyCombo {
                combo: KeyCombo::bare(LogicalKey::MediaPlayPause),
            }
        );
    }

    #[test]
    fn test_engine_pauses_while_recording_or_disabled() {
        let mock = Arc::new(Mutex::new(MockBackend::new()));
        let cfg = AppConfig::default();
        let mut engine = HotkeyEngine::new(cfg, Box::new(SharedMockBackend(mock.clone()))).unwrap();

        engine.set_recording_active(true).unwrap();
        let alt_f1 = KeyCombo::new(Modifiers::new(false, true, false, false), LogicalKey::F1);
        mock.lock().unwrap().simulate_user_hotkey(alt_f1);

        let fired = engine.poll().unwrap();
        assert!(fired.is_empty());
        assert!(mock.lock().unwrap().emitted_actions.is_empty());
    }

    #[test]
    fn test_duplicate_trigger_detection_per_profile() {
        let trigger = KeyCombo::new(Modifiers::new(true, false, false, false), LogicalKey::F1);
        let cfg = AppConfig {
            profiles: vec![
                Profile::new(
                    "Global",
                    Vec::new(),
                    vec![
                        KeybindRule::new("Rule A", trigger, KeyCombo::bare(LogicalKey::VolumeUp)),
                        KeybindRule::new("Rule B", trigger, KeyCombo::bare(LogicalKey::VolumeDown)),
                    ],
                ),
                // Same trigger in an app-specific profile is an intentional override, NOT a conflict!
                Profile::new(
                    "VS Code",
                    vec!["code.exe".to_string()],
                    vec![KeybindRule::new(
                        "Override A",
                        trigger,
                        KeyCombo::bare(LogicalKey::MediaPlayPause),
                    )],
                ),
            ],
            ..AppConfig::default()
        };
        let warnings = HotkeyEngine::find_config_warnings(&cfg);
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("Rule A"));
        assert!(warnings[0].contains("Rule B"));
    }

    #[test]
    fn test_mock_backend_app_profile_switching() {
        let mock = Arc::new(Mutex::new(MockBackend::new()));
        let mut cfg = AppConfig::default();
        let alt_f2 = KeyCombo::new(Modifiers::new(false, true, false, false), LogicalKey::F2);
        cfg.profiles.push(Profile::new(
            "VS Code",
            vec!["code.exe".to_string()],
            vec![KeybindRule::new_action(
                "Snippet",
                alt_f2,
                Action::TypeText {
                    text: "dbg!()".to_string(),
                },
            )],
        ));

        let mut engine = HotkeyEngine::new(cfg, Box::new(SharedMockBackend(mock.clone()))).unwrap();
        assert_eq!(engine.active_profile_name(), "Global");

        mock.lock()
            .unwrap()
            .simulate_foreground_app(Some("code.exe"));
        assert_eq!(engine.active_profile_name(), "VS Code");

        mock.lock().unwrap().simulate_user_hotkey(alt_f2);
        let fired = engine.poll().unwrap();
        assert_eq!(fired.len(), 1);
        assert_eq!(
            mock.lock().unwrap().emitted_actions[0],
            Action::TypeText {
                text: "dbg!()".to_string(),
            }
        );
    }
}
