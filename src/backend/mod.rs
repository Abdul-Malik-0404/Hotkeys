pub mod keymap;
#[cfg(any(target_os = "macos", test))]
#[allow(dead_code)]
pub mod macos;
#[cfg(any(target_os = "windows", test))]
#[allow(dead_code)]
pub mod windows;

use std::collections::{HashMap, VecDeque};
use std::sync::mpsc::Sender;

use anyhow::Result;
use uuid::Uuid;

use crate::config::AppConfig;
use crate::model::{Action, KeyCombo, Modifiers};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FiredEvent {
    pub rule_id: Option<Uuid>,
    pub label: String,
}

pub trait PlatformBackend: Send {
    /// Synchronizes the full configuration (profiles, rules, layers, OSD setting) with the backend.
    /// Returns any non-fatal warnings (e.g. shortcut conflict or permission hint).
    fn apply_config(&mut self, config: &AppConfig, effective_enabled: bool) -> Result<Vec<String>>;

    /// Polls for any triggered hotkeys/layer actions (or returns events queued by worker threads).
    fn poll_and_dispatch(&mut self) -> Result<Vec<FiredEvent>>;

    /// Directly executes an action (used for the GUI Test button or direct dispatch).
    /// Returns an optional user-facing status/OSD message (e.g. "Mic Muted").
    fn execute_action(
        &mut self,
        action: &Action,
        held_trigger_mods: Option<Modifiers>,
    ) -> Result<Option<String>>;

    /// Returns the name of the currently active profile (e.g. "Global" or "VS Code").
    fn active_profile_name(&self) -> String {
        String::from("Global")
    }

    /// Human-readable status string shown in the GUI footer/banner.
    fn status_summary(&self) -> String;

    /// Optional wake channel notified whenever a hotkey fires asynchronously or profile switches.
    fn set_wake_sender(&mut self, _wake_tx: Sender<()>) {}
}

pub fn create_default_backend() -> Box<dyn PlatformBackend> {
    #[cfg(target_os = "windows")]
    {
        Box::new(windows::WindowsBackend::new())
    }
    #[cfg(target_os = "macos")]
    {
        Box::new(macos::MacOsBackend::new())
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        Box::new(MockBackend::new())
    }
}

/// Deterministic in-memory backend for unit and integration testing on any OS.
#[derive(Debug, Default)]
pub struct MockBackend {
    pub global_enabled: bool,
    pub active_profile: String,
    pub active_rules: HashMap<KeyCombo, (Uuid, String, Action)>,
    pub pending_triggers: VecDeque<KeyCombo>,
    pub emitted_actions: Vec<Action>,
    cached_config: Option<AppConfig>,
}

impl MockBackend {
    pub fn new() -> Self {
        Self {
            active_profile: String::from("Global"),
            ..Self::default()
        }
    }

    pub fn simulate_user_hotkey(&mut self, trigger: KeyCombo) {
        self.pending_triggers.push_back(trigger);
    }

    pub fn simulate_foreground_app(&mut self, app_exe: Option<&str>) {
        if let Some(cfg) = self.cached_config.clone() {
            self.rebuild_rules(&cfg, app_exe);
        }
    }

    fn rebuild_rules(&mut self, config: &AppConfig, foreground_app: Option<&str>) -> Vec<String> {
        let (profile_name, resolved) = config.resolve_rules_for_app(foreground_app);
        self.active_profile = profile_name;
        self.active_rules.clear();
        let mut warnings = Vec::new();
        if !self.global_enabled {
            return warnings;
        }
        for rule in resolved {
            if self
                .active_rules
                .insert(rule.trigger, (rule.id, rule.name.clone(), rule.action))
                .is_some()
            {
                warnings.push(format!(
                    "Duplicate trigger '{}' on rule '{}'",
                    rule.trigger, rule.name
                ));
            }
        }
        warnings
    }
}

impl PlatformBackend for MockBackend {
    fn apply_config(&mut self, config: &AppConfig, effective_enabled: bool) -> Result<Vec<String>> {
        self.global_enabled = effective_enabled;
        self.cached_config = Some(config.clone());
        Ok(self.rebuild_rules(config, None))
    }

    fn poll_and_dispatch(&mut self) -> Result<Vec<FiredEvent>> {
        let mut fired = Vec::new();
        while let Some(trigger) = self.pending_triggers.pop_front() {
            if !self.global_enabled {
                continue;
            }
            if let Some((rule_id, name, action)) = self.active_rules.get(&trigger).cloned() {
                self.execute_action(&action, Some(trigger.modifiers))?;
                fired.push(FiredEvent {
                    rule_id: Some(rule_id),
                    label: format!("{} ({} -> {})", name, trigger, action),
                });
            }
        }
        Ok(fired)
    }

    fn execute_action(
        &mut self,
        action: &Action,
        _held_trigger_mods: Option<Modifiers>,
    ) -> Result<Option<String>> {
        self.emitted_actions.push(action.clone());
        Ok(None)
    }

    fn active_profile_name(&self) -> String {
        self.active_profile.clone()
    }

    fn status_summary(&self) -> String {
        format!(
            "MockBackend (profile='{}', {} active rules, enabled={})",
            self.active_profile,
            self.active_rules.len(),
            self.global_enabled
        )
    }
}
