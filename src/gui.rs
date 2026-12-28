use std::path::PathBuf;
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, Margin, RichText, Rounding, Stroke};
use uuid::Uuid;

use crate::config::AppConfig;
use crate::engine::HotkeyEngine;
use crate::ipc::{DaemonProxyHandle, GuiControlEvent};
use crate::logger::{self, LogEntry};
use crate::model::{
    Action, HoldLayer, KeyCombo, KeybindRule, LayerBinding, LogicalKey, MacroStep, Modifiers,
    Profile, SystemCommand,
};
use crate::startup;
use crate::tray::{TrayCommand, TrayController};

const BG_BASE: Color32 = Color32::from_rgb(16, 19, 26);
const BG_PANEL: Color32 = Color32::from_rgb(22, 26, 35);
const BG_CARD: Color32 = Color32::from_rgb(28, 33, 45);
const BG_KEYCAP: Color32 = Color32::from_rgb(40, 47, 63);
const BG_INPUT: Color32 = Color32::from_rgb(14, 17, 24);
const BORDER_SUBTLE: Color32 = Color32::from_rgb(52, 60, 78);
const BORDER_ACCENT: Color32 = Color32::from_rgb(82, 152, 245);
const COLOR_ACTIVE: Color32 = Color32::from_rgb(72, 207, 134);
const COLOR_PAUSED: Color32 = Color32::from_rgb(239, 108, 108);
const COLOR_WARN: Color32 = Color32::from_rgb(255, 193, 94);
const COLOR_INFO: Color32 = Color32::from_rgb(138, 196, 255);
const COLOR_ACCENT_BTN: Color32 = Color32::from_rgb(48, 108, 204);
const TEXT_MUTED: Color32 = Color32::from_rgb(142, 152, 172);

pub fn configure_visuals(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = BG_BASE;
    visuals.window_fill = BG_PANEL;
    visuals.extreme_bg_color = BG_INPUT;
    visuals.faint_bg_color = BG_CARD;

    let rounding = Rounding::same(6.0);
    visuals.widgets.noninteractive.rounding = rounding;
    visuals.widgets.noninteractive.bg_fill = BG_PANEL;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, BORDER_SUBTLE);

    visuals.widgets.inactive.rounding = rounding;
    visuals.widgets.inactive.bg_fill = BG_KEYCAP;
    visuals.widgets.inactive.weak_bg_fill = BG_KEYCAP;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, BORDER_SUBTLE);

    visuals.widgets.hovered.rounding = rounding;
    visuals.widgets.hovered.bg_fill = Color32::from_rgb(52, 62, 84);
    visuals.widgets.hovered.weak_bg_fill = Color32::from_rgb(52, 62, 84);
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, BORDER_ACCENT);

    visuals.widgets.active.rounding = rounding;
    visuals.widgets.active.bg_fill = Color32::from_rgb(62, 76, 104);
    visuals.widgets.active.bg_stroke = Stroke::new(1.5_f32, BORDER_ACCENT);

    visuals.selection.bg_fill = Color32::from_rgb(47, 94, 166);
    visuals.selection.stroke = Stroke::new(1.0_f32, BORDER_ACCENT);
    ctx.set_visuals(visuals);

    let mut style = (*ctx.style()).clone();
    style.spacing.item_spacing = egui::vec2(8.0, 7.0);
    style.spacing.button_padding = egui::vec2(10.0, 5.0);
    ctx.set_style(style);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActiveTab {
    Keybinds,
    Layers,
    Settings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RecordingTarget {
    RuleTrigger {
        profile_id: Uuid,
        rule_id: Uuid,
    },
    RuleActionCombo {
        profile_id: Uuid,
        rule_id: Uuid,
    },
    MacroStepCombo {
        profile_id: Uuid,
        rule_id: Uuid,
        step_idx: usize,
    },
    LayerTapCombo {
        layer_id: Uuid,
    },
    LayerBindingCombo {
        layer_id: Uuid,
        binding_id: Uuid,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LogLevelFilter {
    All,
    WarnAndError,
}

pub struct HotkeysApp {
    engine: HotkeyEngine,
    tray: Option<TrayController>,
    proxy: Option<DaemonProxyHandle>,
    active_tab: ActiveTab,
    selected_profile_idx: usize,
    recording: Option<RecordingTarget>,
    status_message: Option<String>,
    config_path_display: String,
    log_path_display: String,
    allow_quit: bool,
    search_query: String,
    show_logs: bool,
    log_filter: LogLevelFilter,
    cached_logs: Vec<LogEntry>,
    last_log_refresh: Instant,
    startup_enabled: bool,
    import_modal_open: bool,
    import_buffer: String,
}

impl HotkeysApp {
    pub fn new(
        engine: HotkeyEngine,
        tray: Option<TrayController>,
        proxy: Option<DaemonProxyHandle>,
        log_path: PathBuf,
    ) -> Self {
        let config_path_display = AppConfig::default_config_path()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|_| "config.toml".to_string());
        let cached_logs = logger::read_log_file_tail(500);
        let startup_enabled = startup::is_startup_enabled();

        Self {
            engine,
            tray,
            proxy,
            active_tab: ActiveTab::Keybinds,
            selected_profile_idx: 0,
            recording: None,
            status_message: None,
            config_path_display,
            log_path_display: log_path.display().to_string(),
            allow_quit: false,
            search_query: String::new(),
            show_logs: false,
            log_filter: LogLevelFilter::All,
            cached_logs,
            last_log_refresh: Instant::now(),
            startup_enabled,
            import_modal_open: false,
            import_buffer: String::new(),
        }
    }

    fn persist_and_sync(&mut self) {
        // Save config.toml BEFORE syncing so a separate daemon process reads the latest rules.
        match self.engine.config.save() {
            Ok(()) => {
                self.status_message = Some("Saved configuration.".to_string());
            }
            Err(err) => {
                let msg = format!("Failed to save config: {}", err);
                log::error!("{}", msg);
                self.status_message = Some(msg);
            }
        }
        if let Err(err) = self.engine.sync_backend() {
            let msg = format!("Backend sync error: {}", err);
            log::error!("{}", msg);
            self.status_message = Some(msg);
        }
        if let Some(tray) = &self.tray {
            tray.set_global_enabled(self.engine.config.global_enabled);
        }
    }

    fn ensure_valid_profile_idx(&mut self) {
        if self.engine.config.profiles.is_empty() {
            self.engine.config.profiles.push(Profile::new(
                "Global",
                Vec::new(),
                AppConfig::default_rules(),
            ));
        }
        if self.selected_profile_idx >= self.engine.config.profiles.len() {
            self.selected_profile_idx = self.engine.config.profiles.len() - 1;
        }
    }

    fn handle_key_recording(&mut self, ctx: &egui::Context) {
        let Some(rec_target) = self.recording else {
            let _ = self.engine.set_recording_active(false);
            return;
        };

        let _ = self.engine.set_recording_active(true);

        let mut captured: Option<KeyCombo> = None;
        let mut cancel = false;

        ctx.input(|input| {
            for event in &input.events {
                if let egui::Event::Key {
                    key,
                    pressed: true,
                    repeat: false,
                    modifiers,
                    ..
                } = event
                {
                    if *key == egui::Key::Escape && modifiers.is_none() {
                        cancel = true;
                        break;
                    }
                    if let Some(logical_key) = LogicalKey::from_egui_key(*key) {
                        let mods = Modifiers {
                            ctrl: modifiers.ctrl,
                            alt: modifiers.alt,
                            shift: modifiers.shift,
                            meta: modifiers.mac_cmd || modifiers.command && !modifiers.ctrl,
                        };
                        captured = Some(KeyCombo::new(mods, logical_key));
                        break;
                    }
                }
            }
        });

        if cancel {
            self.recording = None;
            let _ = self.engine.set_recording_active(false);
            return;
        }

        if let Some(combo) = captured {
            match rec_target {
                RecordingTarget::RuleTrigger {
                    profile_id,
                    rule_id,
                } => {
                    if let Some(rule) = self
                        .engine
                        .config
                        .profiles
                        .iter_mut()
                        .find(|p| p.id == profile_id)
                        .and_then(|p| p.rules.iter_mut().find(|r| r.id == rule_id))
                    {
                        log::info!("Updated trigger for '{}' to {}", rule.name, combo);
                        rule.trigger = combo;
                    }
                }
                RecordingTarget::RuleActionCombo {
                    profile_id,
                    rule_id,
                } => {
                    if let Some(rule) = self
                        .engine
                        .config
                        .profiles
                        .iter_mut()
                        .find(|p| p.id == profile_id)
                        .and_then(|p| p.rules.iter_mut().find(|r| r.id == rule_id))
                    {
                        rule.action = Action::KeyCombo { combo };
                    }
                }
                RecordingTarget::MacroStepCombo {
                    profile_id,
                    rule_id,
                    step_idx,
                } => {
                    if let Some(Action::Macro { steps }) = self
                        .engine
                        .config
                        .profiles
                        .iter_mut()
                        .find(|p| p.id == profile_id)
                        .and_then(|p| p.rules.iter_mut().find(|r| r.id == rule_id))
                        .map(|r| &mut r.action)
                    {
                        if let Some(MacroStep::KeyCombo { combo: c }) = steps.get_mut(step_idx) {
                            *c = combo;
                        }
                    }
                }
                RecordingTarget::LayerTapCombo { layer_id } => {
                    if let Some(layer) = self
                        .engine
                        .config
                        .layers
                        .iter_mut()
                        .find(|l| l.id == layer_id)
                    {
                        layer.tap_action = Some(Action::KeyCombo { combo });
                    }
                }
                RecordingTarget::LayerBindingCombo {
                    layer_id,
                    binding_id,
                } => {
                    if let Some(binding) = self
                        .engine
                        .config
                        .layers
                        .iter_mut()
                        .find(|l| l.id == layer_id)
                        .and_then(|l| l.bindings.iter_mut().find(|b| b.id == binding_id))
                    {
                        binding.action = Action::KeyCombo { combo };
                    }
                }
            }
            self.recording = None;
            let _ = self.engine.set_recording_active(false);
            self.persist_and_sync();
        }
    }

    fn handle_tray_commands(&mut self, ctx: &egui::Context) {
        if let Some(tray) = &self.tray {
            let cmds: Vec<_> = std::iter::from_fn(|| tray.try_recv()).collect();
            for cmd in cmds {
                match cmd {
                    TrayCommand::ShowWindow => {
                        log::info!("Restoring window from system tray");
                        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                    }
                    TrayCommand::ToggleGlobalEnabled => {
                        self.engine.config.global_enabled = !self.engine.config.global_enabled;
                        log::info!(
                            "Toggled global hotkeys from tray -> enabled={}",
                            self.engine.config.global_enabled
                        );
                        self.persist_and_sync();
                    }
                    TrayCommand::Quit => {
                        log::info!("Quit requested from system tray");
                        self.allow_quit = true;
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                }
            }
        }

        if let Some(proxy) = &self.proxy {
            while let Ok(evt) = proxy.control_rx.try_recv() {
                match evt {
                    GuiControlEvent::Focus => {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                    }
                    GuiControlEvent::SetGlobalEnabled(enabled) => {
                        self.engine.config.global_enabled = enabled;
                    }
                    GuiControlEvent::ActiveProfile(_) => {}
                }
            }
        }
    }

    fn render_combo_editor(
        ui: &mut egui::Ui,
        id_salt: &str,
        combo: &mut KeyCombo,
        is_recording: bool,
        width: f32,
        on_toggle_record: &mut bool,
    ) -> bool {
        let mut changed = false;

        ui.horizontal(|ui| {
            let btn = if is_recording {
                egui::Button::new(
                    RichText::new("Press keys... (Esc)")
                        .color(COLOR_WARN)
                        .strong(),
                )
                .stroke(Stroke::new(1.5_f32, COLOR_WARN))
                .fill(Color32::from_rgb(56, 44, 24))
            } else {
                egui::Button::new(
                    RichText::new(combo.to_string())
                        .monospace()
                        .strong()
                        .color(Color32::from_rgb(232, 238, 250)),
                )
                .fill(BG_KEYCAP)
                .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
            };

            if ui
                .add_sized([width, 26.0], btn)
                .on_hover_text("Click and press any key combination on your keyboard")
                .clicked()
            {
                *on_toggle_record = true;
            }

            ui.menu_button("Edit", |ui| {
                ui.label(RichText::new("Modifiers").strong());
                ui.horizontal(|ui| {
                    changed |= ui.checkbox(&mut combo.modifiers.ctrl, "Ctrl").changed();
                    changed |= ui.checkbox(&mut combo.modifiers.alt, "Alt").changed();
                    changed |= ui.checkbox(&mut combo.modifiers.shift, "Shift").changed();
                    changed |= ui
                        .checkbox(&mut combo.modifiers.meta, Modifiers::meta_label())
                        .changed();
                });
                ui.separator();
                ui.label(RichText::new("Key (including Media/Volume)").strong());
                render_key_picker(ui, id_salt, &mut combo.key, &mut changed);
            });
        });

        changed
    }

    fn render_action_kind_picker(ui: &mut egui::Ui, id_salt: &str, action: &mut Action) -> bool {
        let mut changed = false;
        let current_label = action.kind_label();
        egui::ComboBox::from_id_salt(id_salt)
            .selected_text(current_label)
            .width(104.0)
            .show_ui(ui, |ui| {
                if ui
                    .selectable_label(matches!(action, Action::KeyCombo { .. }), "Key Combo")
                    .clicked()
                    && !matches!(action, Action::KeyCombo { .. })
                {
                    *action = Action::KeyCombo {
                        combo: KeyCombo::bare(LogicalKey::MediaPlayPause),
                    };
                    changed = true;
                }
                if ui
                    .selectable_label(matches!(action, Action::TypeText { .. }), "Type Text")
                    .clicked()
                    && !matches!(action, Action::TypeText { .. })
                {
                    *action = Action::TypeText {
                        text: String::new(),
                    };
                    changed = true;
                }
                if ui
                    .selectable_label(matches!(action, Action::LaunchApp { .. }), "Launch App")
                    .clicked()
                    && !matches!(action, Action::LaunchApp { .. })
                {
                    *action = Action::LaunchApp {
                        command: if cfg!(target_os = "windows") {
                            "notepad.exe".to_string()
                        } else {
                            "/System/Applications/TextEdit.app".to_string()
                        },
                        args: Vec::new(),
                    };
                    changed = true;
                }
                if ui
                    .selectable_label(matches!(action, Action::OpenUrl { .. }), "Open URL")
                    .clicked()
                    && !matches!(action, Action::OpenUrl { .. })
                {
                    *action = Action::OpenUrl {
                        url: "https://".to_string(),
                    };
                    changed = true;
                }
                if ui
                    .selectable_label(matches!(action, Action::Macro { .. }), "Macro")
                    .clicked()
                    && !matches!(action, Action::Macro { .. })
                {
                    *action = Action::Macro {
                        steps: vec![
                            MacroStep::KeyCombo {
                                combo: KeyCombo::new(
                                    Modifiers::new(true, false, false, false),
                                    LogicalKey::C,
                                ),
                            },
                            MacroStep::DelayMs { ms: 50 },
                        ],
                    };
                    changed = true;
                }
                if ui
                    .selectable_label(matches!(action, Action::System { .. }), "System")
                    .clicked()
                    && !matches!(action, Action::System { .. })
                {
                    *action = Action::System {
                        command: SystemCommand::MicMute,
                    };
                    changed = true;
                }
            });
        changed
    }

    fn render_action_editor(
        ui: &mut egui::Ui,
        id_prefix: &str,
        action: &mut Action,
        combo_target: RecordingTarget,
        next_recording: &mut Option<RecordingTarget>,
        macro_step_target: Option<impl Fn(usize) -> RecordingTarget>,
    ) -> bool {
        let mut changed = false;
        changed |= Self::render_action_kind_picker(ui, &format!("{}_kind", id_prefix), action);

        match action {
            Action::KeyCombo { combo } => {
                let is_rec = *next_recording == Some(combo_target);
                let mut toggle = false;
                changed |= Self::render_combo_editor(
                    ui,
                    &format!("{}_combo", id_prefix),
                    combo,
                    is_rec,
                    165.0,
                    &mut toggle,
                );
                if toggle {
                    *next_recording = if is_rec { None } else { Some(combo_target) };
                }
            }
            Action::TypeText { text } => {
                let resp = ui.add(
                    egui::TextEdit::singleline(text)
                        .hint_text("Text to type...")
                        .desired_width(210.0),
                );
                if resp.lost_focus() {
                    changed = true;
                }
            }
            Action::LaunchApp { command, args } => {
                let cmd_resp = ui.add(
                    egui::TextEdit::singleline(command)
                        .hint_text("App path or exe...")
                        .desired_width(135.0),
                );
                if cmd_resp.lost_focus() {
                    changed = true;
                }
                let mut args_joined = args.join(" ");
                let args_resp = ui.add(
                    egui::TextEdit::singleline(&mut args_joined)
                        .hint_text("args...")
                        .desired_width(80.0),
                );
                if args_resp.changed() {
                    *args = args_joined
                        .split_whitespace()
                        .map(|s| s.to_string())
                        .collect();
                }
                if args_resp.lost_focus() {
                    changed = true;
                }
            }
            Action::OpenUrl { url } => {
                let resp = ui.add(
                    egui::TextEdit::singleline(url)
                        .hint_text("https://example.com")
                        .desired_width(220.0),
                );
                if resp.lost_focus() {
                    changed = true;
                }
            }
            Action::System { command } => {
                egui::ComboBox::from_id_salt(format!("{}_sys", id_prefix))
                    .selected_text(command.label())
                    .width(190.0)
                    .show_ui(ui, |ui| {
                        for &cmd in SystemCommand::ALL {
                            if ui.selectable_value(command, cmd, cmd.label()).changed() {
                                changed = true;
                            }
                        }
                    });
            }
            Action::Macro { steps } => {
                ui.menu_button(format!("{} step(s)...", steps.len()), |ui| {
                    let mut remove_idx: Option<usize> = None;
                    for (idx, step) in steps.iter_mut().enumerate() {
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(format!("{}.", idx + 1))
                                    .small()
                                    .color(TEXT_MUTED),
                            );
                            match step {
                                MacroStep::KeyCombo { combo } => {
                                    let rec_t = macro_step_target.as_ref().map(|f| f(idx));
                                    let is_rec = rec_t.is_some() && *next_recording == rec_t;
                                    let mut toggle = false;
                                    changed |= Self::render_combo_editor(
                                        ui,
                                        &format!("{}_step_{}", id_prefix, idx),
                                        combo,
                                        is_rec,
                                        130.0,
                                        &mut toggle,
                                    );
                                    if toggle {
                                        if let Some(t) = rec_t {
                                            *next_recording = if is_rec { None } else { Some(t) };
                                        }
                                    }
                                }
                                MacroStep::TypeText { text } => {
                                    let r = ui.add(
                                        egui::TextEdit::singleline(text)
                                            .hint_text("Text...")
                                            .desired_width(140.0),
                                    );
                                    if r.lost_focus() {
                                        changed = true;
                                    }
                                }
                                MacroStep::DelayMs { ms } => {
                                    let mut val = *ms;
                                    if ui
                                        .add(
                                            egui::DragValue::new(&mut val)
                                                .range(10..=5000)
                                                .suffix(" ms"),
                                        )
                                        .changed()
                                    {
                                        *ms = val;
                                        changed = true;
                                    }
                                }
                            }
                            if ui.small_button("×").clicked() {
                                remove_idx = Some(idx);
                            }
                        });
                    }
                    if let Some(idx) = remove_idx {
                        steps.remove(idx);
                        changed = true;
                    }
                    ui.separator();
                    ui.horizontal(|ui| {
                        if ui.small_button("+ Key").clicked() {
                            steps.push(MacroStep::KeyCombo {
                                combo: KeyCombo::bare(LogicalKey::Space),
                            });
                            changed = true;
                        }
                        if ui.small_button("+ Text").clicked() {
                            steps.push(MacroStep::TypeText {
                                text: String::new(),
                            });
                            changed = true;
                        }
                        if ui.small_button("+ Delay").clicked() {
                            steps.push(MacroStep::DelayMs { ms: 50 });
                            changed = true;
                        }
                    });
                });
            }
        }

        changed
    }

    fn render_keybinds_tab(&mut self, ui: &mut egui::Ui) {
        self.ensure_valid_profile_idx();

        let mut any_changed = false;
        let mut test_action: Option<Action> = None;
        let mut delete_rule_id: Option<Uuid> = None;
        let mut delete_profile_idx: Option<usize> = None;
        let mut next_recording = self.recording;
        let mut copied_profile: Option<String> = None;

        // Profile selector bar
        egui::Frame::none()
            .fill(BG_PANEL)
            .rounding(Rounding::same(8.0))
            .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
            .inner_margin(Margin::symmetric(12.0, 8.0))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Profile:").strong().color(TEXT_MUTED));
                    let selected_name = self.engine.config.profiles[self.selected_profile_idx]
                        .name
                        .clone();
                    egui::ComboBox::from_id_salt("profile_selector")
                        .selected_text(selected_name)
                        .width(150.0)
                        .show_ui(ui, |ui| {
                            for (idx, profile) in self.engine.config.profiles.iter().enumerate() {
                                let label = if profile.is_global() {
                                    format!("{} (Global)", profile.name)
                                } else {
                                    format!("{} [{}]", profile.name, profile.app_match.join(", "))
                                };
                                ui.selectable_value(&mut self.selected_profile_idx, idx, label);
                            }
                        });

                    if ui.button("+ Profile").clicked() {
                        let new_prof = Profile::new(
                            format!("App Profile {}", self.engine.config.profiles.len()),
                            vec!["code.exe".to_string()],
                            Vec::new(),
                        );
                        self.engine.config.profiles.push(new_prof);
                        self.selected_profile_idx = self.engine.config.profiles.len() - 1;
                        any_changed = true;
                    }

                    if ui
                        .button("Export")
                        .on_hover_text("Copy profile TOML to clipboard")
                        .clicked()
                    {
                        let prof = &self.engine.config.profiles[self.selected_profile_idx];
                        if let Ok(toml_str) = AppConfig::export_profile_toml(prof) {
                            copied_profile = Some(toml_str);
                        }
                    }

                    if ui
                        .button("Import")
                        .on_hover_text("Import a profile from TOML")
                        .clicked()
                    {
                        self.import_modal_open = true;
                        self.import_buffer.clear();
                    }

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let active_name = self.engine.active_profile_name();
                        ui.label(
                            RichText::new(format!("Active now: {}", active_name))
                                .small()
                                .strong()
                                .color(COLOR_ACTIVE),
                        );
                    });
                });

                ui.add_space(4.0);
                let can_delete = self.engine.config.profiles.len() > 1;
                let profile = &mut self.engine.config.profiles[self.selected_profile_idx];
                ui.horizontal(|ui| {
                    any_changed |= ui.checkbox(&mut profile.enabled, "Enabled").changed();
                    ui.label(RichText::new("Name:").small().color(TEXT_MUTED));
                    let name_r =
                        ui.add(egui::TextEdit::singleline(&mut profile.name).desired_width(130.0));
                    if name_r.lost_focus() {
                        any_changed = true;
                    }
                    ui.label(RichText::new("Apps:").small().color(TEXT_MUTED));
                    let mut apps_str = profile.app_match.join(", ");
                    let apps_r = ui.add(
                        egui::TextEdit::singleline(&mut apps_str)
                            .hint_text("empty = Global, or e.g. code.exe, spotify.exe")
                            .desired_width(250.0),
                    );
                    if apps_r.changed() {
                        profile.app_match = apps_str
                            .split(',')
                            .map(|s| s.trim().to_string())
                            .filter(|s| !s.is_empty())
                            .collect();
                    }
                    if apps_r.lost_focus() {
                        any_changed = true;
                    }

                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new("+ Rule").strong().color(Color32::WHITE),
                            )
                            .fill(COLOR_ACCENT_BTN),
                        )
                        .clicked()
                    {
                        let new_rule = KeybindRule::new(
                            format!("Rule {}", profile.rules.len() + 1),
                            KeyCombo::new(Modifiers::new(true, true, false, false), LogicalKey::F8),
                            KeyCombo::bare(LogicalKey::MediaPlayPause),
                        );
                        profile.rules.push(new_rule);
                        any_changed = true;
                    }

                    if can_delete
                        && ui
                            .button(RichText::new("Delete Profile").small().color(COLOR_PAUSED))
                            .clicked()
                    {
                        delete_profile_idx = Some(self.selected_profile_idx);
                    }
                });
            });

        if let Some(toml_str) = copied_profile {
            ui.ctx().copy_text(toml_str);
            self.status_message = Some("Exported profile TOML to clipboard.".to_string());
        }

        ui.add_space(8.0);
        let query = self.search_query.trim().to_lowercase();
        let profile_id = self.engine.config.profiles[self.selected_profile_idx].id;

        egui::ScrollArea::vertical()
            .id_salt("rules_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let profile = &mut self.engine.config.profiles[self.selected_profile_idx];
                if profile.rules.is_empty() {
                    ui.label(
                        RichText::new(
                            "No rules in this profile yet. Click '+ Rule' above to add one.",
                        )
                        .color(TEXT_MUTED),
                    );
                }

                for rule in &mut profile.rules {
                    if !query.is_empty() {
                        let matches = rule.name.to_lowercase().contains(&query)
                            || rule.trigger.to_string().to_lowercase().contains(&query)
                            || rule.action.to_string().to_lowercase().contains(&query);
                        if !matches {
                            continue;
                        }
                    }

                    let rule_id = rule.id;
                    let card_stroke = if rule.enabled {
                        Stroke::new(1.0_f32, BORDER_SUBTLE)
                    } else {
                        Stroke::new(1.0_f32, Color32::from_rgb(36, 41, 54))
                    };

                    egui::Frame::none()
                        .fill(BG_CARD)
                        .rounding(Rounding::same(8.0))
                        .stroke(card_stroke)
                        .inner_margin(Margin::symmetric(10.0, 8.0))
                        .show(ui, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                any_changed |= ui.checkbox(&mut rule.enabled, "").changed();
                                let name_r = ui.add(
                                    egui::TextEdit::singleline(&mut rule.name).desired_width(120.0),
                                );
                                if name_r.lost_focus() {
                                    any_changed = true;
                                }

                                let trig_target = RecordingTarget::RuleTrigger {
                                    profile_id,
                                    rule_id,
                                };
                                let is_rec_trig = next_recording == Some(trig_target);
                                let mut toggle_trig = false;
                                any_changed |= Self::render_combo_editor(
                                    ui,
                                    &format!("trig_{}", rule_id),
                                    &mut rule.trigger,
                                    is_rec_trig,
                                    145.0,
                                    &mut toggle_trig,
                                );
                                if toggle_trig {
                                    next_recording =
                                        if is_rec_trig { None } else { Some(trig_target) };
                                }

                                ui.label(RichText::new("→").strong().size(16.0).color(COLOR_INFO));

                                let action_target = RecordingTarget::RuleActionCombo {
                                    profile_id,
                                    rule_id,
                                };
                                any_changed |= Self::render_action_editor(
                                    ui,
                                    &format!("act_{}", rule_id),
                                    &mut rule.action,
                                    action_target,
                                    &mut next_recording,
                                    Some(move |step_idx| RecordingTarget::MacroStepCombo {
                                        profile_id,
                                        rule_id,
                                        step_idx,
                                    }),
                                );

                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if ui
                                            .button(RichText::new("Delete").color(COLOR_PAUSED))
                                            .clicked()
                                        {
                                            delete_rule_id = Some(rule_id);
                                        }
                                        if ui
                                            .button("Test")
                                            .on_hover_text("Execute this action now")
                                            .clicked()
                                        {
                                            test_action = Some(rule.action.clone());
                                        }
                                    },
                                );
                            });
                        });
                    ui.add_space(6.0);
                }
            });

        self.recording = next_recording;

        if let Some(id) = delete_rule_id {
            self.engine.config.profiles[self.selected_profile_idx]
                .rules
                .retain(|r| r.id != id);
            any_changed = true;
        }
        if let Some(idx) = delete_profile_idx {
            self.engine.config.profiles.remove(idx);
            self.ensure_valid_profile_idx();
            any_changed = true;
        }
        if any_changed {
            self.persist_and_sync();
        }
        if let Some(action) = test_action {
            self.run_test_action(&action);
        }
    }

    fn render_layers_tab(&mut self, ui: &mut egui::Ui) {
        let mut any_changed = false;
        let mut delete_layer_id: Option<Uuid> = None;
        let mut test_action: Option<Action> = None;
        let mut next_recording = self.recording;

        ui.horizontal(|ui| {
            ui.label(
                RichText::new(
                    "Hold any key (like Menu or CapsLock) as a custom Fn layer. Optionally run a Tap Action when released without pressing another key.",
                )
                .small()
                .color(TEXT_MUTED),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add(
                        egui::Button::new(RichText::new("+ Add Layer").strong().color(Color32::WHITE))
                            .fill(COLOR_ACCENT_BTN),
                    )
                    .clicked()
                {
                    let layer = HoldLayer::new(
                        format!("Layer {}", self.engine.config.layers.len() + 1),
                        LogicalKey::CapsLock,
                        Some(Action::KeyCombo {
                            combo: KeyCombo::bare(LogicalKey::Escape),
                        }),
                        vec![LayerBinding::new(
                            "Left Arrow",
                            LogicalKey::H,
                            Action::KeyCombo {
                                combo: KeyCombo::bare(LogicalKey::ArrowLeft),
                            },
                        )],
                    );
                    self.engine.config.layers.push(layer);
                    any_changed = true;
                }
            });
        });

        ui.add_space(6.0);
        egui::ScrollArea::vertical()
            .id_salt("layers_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for layer in &mut self.engine.config.layers {
                    let layer_id = layer.id;
                    let card_stroke = if layer.enabled {
                        Stroke::new(1.0_f32, BORDER_ACCENT)
                    } else {
                        Stroke::new(1.0_f32, BORDER_SUBTLE)
                    };

                    egui::Frame::none()
                        .fill(BG_CARD)
                        .rounding(Rounding::same(8.0))
                        .stroke(card_stroke)
                        .inner_margin(Margin::symmetric(12.0, 10.0))
                        .show(ui, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                any_changed |= ui.checkbox(&mut layer.enabled, "Enabled").changed();
                                let nr = ui.add(
                                    egui::TextEdit::singleline(&mut layer.name)
                                        .desired_width(140.0),
                                );
                                if nr.lost_focus() {
                                    any_changed = true;
                                }
                                ui.label(RichText::new("Hold Key:").small().color(TEXT_MUTED));
                                render_key_picker(
                                    ui,
                                    &format!("hold_{}", layer_id),
                                    &mut layer.hold_key,
                                    &mut any_changed,
                                );

                                let mut has_tap = layer.tap_action.is_some();
                                if ui.checkbox(&mut has_tap, "Tap Action:").changed() {
                                    layer.tap_action = if has_tap {
                                        Some(Action::KeyCombo {
                                            combo: KeyCombo::bare(layer.hold_key),
                                        })
                                    } else {
                                        None
                                    };
                                    any_changed = true;
                                }
                                if let Some(tap) = layer.tap_action.as_mut() {
                                    any_changed |= Self::render_action_editor(
                                        ui,
                                        &format!("tap_{}", layer_id),
                                        tap,
                                        RecordingTarget::LayerTapCombo { layer_id },
                                        &mut next_recording,
                                        None::<fn(usize) -> RecordingTarget>,
                                    );
                                }

                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if ui
                                            .button(
                                                RichText::new("Delete Layer")
                                                    .small()
                                                    .color(COLOR_PAUSED),
                                            )
                                            .clicked()
                                        {
                                            delete_layer_id = Some(layer_id);
                                        }
                                        if ui.small_button("+ Binding").clicked() {
                                            layer.bindings.push(LayerBinding::new(
                                                "New Binding",
                                                LogicalKey::F1,
                                                Action::KeyCombo {
                                                    combo: KeyCombo::bare(
                                                        LogicalKey::MediaPlayPause,
                                                    ),
                                                },
                                            ));
                                            any_changed = true;
                                        }
                                    },
                                );
                            });

                            ui.add_space(6.0);
                            let mut remove_binding_id: Option<Uuid> = None;
                            for binding in &mut layer.bindings {
                                let binding_id = binding.id;
                                ui.horizontal_wrapped(|ui| {
                                    ui.add_space(16.0);
                                    any_changed |= ui.checkbox(&mut binding.enabled, "").changed();
                                    let bnr = ui.add(
                                        egui::TextEdit::singleline(&mut binding.name)
                                            .desired_width(115.0),
                                    );
                                    if bnr.lost_focus() {
                                        any_changed = true;
                                    }
                                    render_key_picker(
                                        ui,
                                        &format!("bkey_{}", binding_id),
                                        &mut binding.key,
                                        &mut any_changed,
                                    );
                                    ui.label(RichText::new("→").color(COLOR_INFO));
                                    any_changed |= Self::render_action_editor(
                                        ui,
                                        &format!("bact_{}", binding_id),
                                        &mut binding.action,
                                        RecordingTarget::LayerBindingCombo {
                                            layer_id,
                                            binding_id,
                                        },
                                        &mut next_recording,
                                        None::<fn(usize) -> RecordingTarget>,
                                    );
                                    if ui.small_button("Test").clicked() {
                                        test_action = Some(binding.action.clone());
                                    }
                                    if ui
                                        .small_button(RichText::new("×").color(COLOR_PAUSED))
                                        .clicked()
                                    {
                                        remove_binding_id = Some(binding_id);
                                    }
                                });
                            }
                            if let Some(id) = remove_binding_id {
                                layer.bindings.retain(|b| b.id != id);
                                any_changed = true;
                            }
                        });
                    ui.add_space(8.0);
                }
            });

        self.recording = next_recording;
        if let Some(id) = delete_layer_id {
            self.engine.config.layers.retain(|l| l.id != id);
            any_changed = true;
        }
        if any_changed {
            self.persist_and_sync();
        }
        if let Some(action) = test_action {
            self.run_test_action(&action);
        }
    }

    fn render_settings_tab(&mut self, ui: &mut egui::Ui) {
        let mut any_changed = false;
        egui::Frame::none()
            .fill(BG_CARD)
            .rounding(Rounding::same(8.0))
            .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
            .inner_margin(Margin::symmetric(16.0, 14.0))
            .show(ui, |ui| {
                ui.heading("General & Behavior");
                ui.add_space(6.0);

                if ui
                    .checkbox(
                        &mut self.startup_enabled,
                        "Launch automatically on login (minimized to tray)",
                    )
                    .changed()
                {
                    match startup::set_startup_enabled(self.startup_enabled) {
                        Ok(()) => {
                            self.status_message = Some(if self.startup_enabled {
                                "Enabled launch on startup.".to_string()
                            } else {
                                "Disabled launch on startup.".to_string()
                            });
                        }
                        Err(err) => {
                            self.startup_enabled = !self.startup_enabled;
                            self.status_message = Some(format!("Startup setting failed: {}", err));
                        }
                    }
                }

                any_changed |= ui
                    .checkbox(
                        &mut self.engine.config.start_minimized,
                        "Start minimized in system tray",
                    )
                    .changed();

                any_changed |= ui
                    .checkbox(
                        &mut self.engine.config.osd_enabled,
                        "Show On-Screen Display (OSD) overlay on hotkey, mic mute & profile switch",
                    )
                    .changed();

                ui.add_space(12.0);
                ui.separator();
                ui.add_space(8.0);
                ui.heading("Files & Diagnostics");
                ui.add_space(4.0);
                ui.label(
                    RichText::new(format!("Config file: {}", self.config_path_display))
                        .monospace()
                        .small()
                        .color(TEXT_MUTED),
                );
                ui.label(
                    RichText::new(format!("Log file:    {}", self.log_path_display))
                        .monospace()
                        .small()
                        .color(TEXT_MUTED),
                );

                ui.add_space(12.0);
                if ui.button("Restore Default Profiles & Layers").clicked() {
                    log::info!("Restoring default config");
                    let preserved_enabled = self.engine.config.global_enabled;
                    self.engine.config = AppConfig::default();
                    self.engine.config.global_enabled = preserved_enabled;
                    self.selected_profile_idx = 0;
                    self.recording = None;
                    any_changed = true;
                }
            });

        if any_changed {
            self.persist_and_sync();
        }
    }

    fn run_test_action(&mut self, action: &Action) {
        match self.engine.test_action(action) {
            Ok(Some(note)) => {
                self.status_message = Some(format!("Test OK: {} ({})", action, note));
            }
            Ok(None) => {
                self.status_message = Some(format!("Executed test action: {}", action));
            }
            Err(err) => {
                self.status_message = Some(format!("Failed to execute test action: {}", err));
            }
        }
    }

    fn render_import_modal(&mut self, ctx: &egui::Context) {
        if !self.import_modal_open {
            return;
        }
        let mut open = self.import_modal_open;
        let mut do_import = false;
        let mut close = false;
        egui::Window::new("Import Profile (TOML)")
            .open(&mut open)
            .resizable(true)
            .default_width(480.0)
            .show(ctx, |ui| {
                ui.label("Paste an exported profile TOML snippet below:");
                ui.add(
                    egui::TextEdit::multiline(&mut self.import_buffer)
                        .code_editor()
                        .desired_rows(12)
                        .desired_width(f32::INFINITY),
                );
                ui.horizontal(|ui| {
                    if ui.button("Import Profile").clicked() {
                        do_import = true;
                    }
                    if ui.button("Cancel").clicked() {
                        close = true;
                    }
                });
            });
        self.import_modal_open = open && !close;
        if do_import {
            match AppConfig::import_profile_toml(&self.import_buffer) {
                Ok(profile) => {
                    let name = profile.name.clone();
                    self.engine.config.profiles.push(profile);
                    self.selected_profile_idx = self.engine.config.profiles.len() - 1;
                    self.import_modal_open = false;
                    self.persist_and_sync();
                    self.status_message = Some(format!("Imported profile '{}'.", name));
                }
                Err(err) => {
                    self.status_message = Some(format!("Import failed: {}", err));
                }
            }
        }
    }

    fn render_logs_panel(&mut self, ctx: &egui::Context) {
        if self.last_log_refresh.elapsed() >= Duration::from_millis(300) {
            self.cached_logs = logger::read_log_file_tail(500);
            self.last_log_refresh = Instant::now();
        }

        egui::TopBottomPanel::bottom("logs_panel")
            .resizable(true)
            .default_height(160.0)
            .min_height(100.0)
            .frame(
                egui::Frame::none()
                    .fill(BG_PANEL)
                    .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                    .inner_margin(Margin::symmetric(12.0, 8.0)),
            )
            .show(ctx, |ui| {
                let mut clear_clicked = false;
                let filtered: Vec<_> = self
                    .cached_logs
                    .iter()
                    .filter(|entry| match self.log_filter {
                        LogLevelFilter::All => true,
                        LogLevelFilter::WarnAndError => {
                            matches!(entry.level, log::Level::Warn | log::Level::Error)
                        }
                    })
                    .collect();

                ui.horizontal(|ui| {
                    ui.label(RichText::new("Diagnostic Logs").strong().size(13.5));
                    ui.label(
                        RichText::new(format!("({})", filtered.len()))
                            .small()
                            .color(TEXT_MUTED),
                    );
                    ui.separator();
                    ui.selectable_value(&mut self.log_filter, LogLevelFilter::All, "All");
                    ui.selectable_value(
                        &mut self.log_filter,
                        LogLevelFilter::WarnAndError,
                        "Warn / Error",
                    );

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button("Clear").clicked() {
                            clear_clicked = true;
                        }
                        if ui.small_button("Copy Logs").clicked() {
                            let dump = filtered
                                .iter()
                                .map(|e| format!("[{} {:<5}] {}", e.timestamp, e.level, e.message))
                                .collect::<Vec<_>>()
                                .join("\n");
                            ctx.copy_text(dump);
                            self.status_message = Some("Copied logs to clipboard.".to_string());
                        }
                        ui.label(
                            RichText::new(format!("File: {}", self.log_path_display))
                                .small()
                                .color(TEXT_MUTED),
                        );
                    });
                });

                ui.add_space(4.0);
                egui::Frame::none()
                    .fill(BG_INPUT)
                    .rounding(Rounding::same(6.0))
                    .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                    .inner_margin(Margin::symmetric(8.0, 6.0))
                    .show(ui, |ui| {
                        egui::ScrollArea::vertical()
                            .id_salt("diagnostic_logs_scroll")
                            .stick_to_bottom(true)
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                if filtered.is_empty() {
                                    ui.label(
                                        RichText::new("No log entries matching filter.")
                                            .small()
                                            .color(TEXT_MUTED),
                                    );
                                }
                                for entry in filtered {
                                    let level_color = match entry.level {
                                        log::Level::Error => COLOR_PAUSED,
                                        log::Level::Warn => COLOR_WARN,
                                        log::Level::Info => COLOR_INFO,
                                        log::Level::Debug | log::Level::Trace => TEXT_MUTED,
                                    };
                                    ui.horizontal_wrapped(|ui| {
                                        ui.spacing_mut().item_spacing.x = 6.0;
                                        ui.label(
                                            RichText::new(&entry.timestamp)
                                                .monospace()
                                                .small()
                                                .color(TEXT_MUTED),
                                        );
                                        ui.label(
                                            RichText::new(format!("{:<5}", entry.level))
                                                .monospace()
                                                .small()
                                                .strong()
                                                .color(level_color),
                                        );
                                        ui.label(
                                            RichText::new(&entry.message)
                                                .monospace()
                                                .small()
                                                .color(Color32::from_rgb(220, 226, 238)),
                                        );
                                    });
                                }
                            });
                    });

                if clear_clicked {
                    logger::clear_memory_logs();
                    self.cached_logs.clear();
                }
            });
    }
}

fn render_key_picker(ui: &mut egui::Ui, id_salt: &str, key: &mut LogicalKey, changed: &mut bool) {
    egui::ComboBox::from_id_salt(id_salt)
        .selected_text(key.label())
        .width(145.0)
        .show_ui(ui, |ui| {
            let mut current_category = "";
            for &k in LogicalKey::ALL {
                if k.category() != current_category {
                    current_category = k.category();
                    ui.separator();
                    ui.label(RichText::new(current_category).strong().small());
                }
                if ui.selectable_value(key, k, k.label()).changed() {
                    *changed = true;
                }
            }
        });
}

impl eframe::App for HotkeysApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.handle_tray_commands(ctx);
        self.handle_key_recording(ctx);
        if let Err(err) = self.engine.poll() {
            let msg = format!("Hotkey dispatch error: {}", err);
            log::error!("{}", msg);
            self.status_message = Some(msg);
        }

        let is_minimized = ctx.input(|i| i.viewport().minimized.unwrap_or(false));
        if self.recording.is_some() {
            ctx.request_repaint_after(Duration::from_millis(50));
        } else if !is_minimized {
            ctx.request_repaint_after(Duration::from_millis(250));
        }

        if ctx.input(|i| i.viewport().close_requested()) && !self.allow_quit {
            if self.proxy.is_some() {
                log::info!("Closing GUI window; background daemon remains active");
            } else {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
                log::info!("Window minimized; hotkeys remain active");
                self.status_message =
                    Some("Minimized to background. Hotkeys remain active.".to_string());
            }
        }

        egui::TopBottomPanel::top("top_bar")
            .frame(
                egui::Frame::none()
                    .fill(BG_PANEL)
                    .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                    .inner_margin(Margin::symmetric(14.0, 10.0)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("Hotkeys")
                            .heading()
                            .strong()
                            .color(Color32::WHITE),
                    );
                    ui.add_space(4.0);

                    let enabled = self.engine.config.global_enabled;
                    let (badge_text, badge_color, badge_bg) = if enabled {
                        (
                            "● Active",
                            COLOR_ACTIVE,
                            Color32::from_rgba_unmultiplied(72, 207, 134, 24),
                        )
                    } else {
                        (
                            "⏸ Paused",
                            COLOR_PAUSED,
                            Color32::from_rgba_unmultiplied(239, 108, 108, 24),
                        )
                    };
                    let status_btn =
                        egui::Button::new(RichText::new(badge_text).color(badge_color).strong())
                            .fill(badge_bg)
                            .stroke(Stroke::new(1.0_f32, badge_color));
                    if ui
                        .add(status_btn)
                        .on_hover_text("Click to pause or resume all global hotkeys")
                        .clicked()
                    {
                        self.engine.config.global_enabled = !enabled;
                        self.persist_and_sync();
                    }

                    ui.separator();
                    ui.selectable_value(&mut self.active_tab, ActiveTab::Keybinds, "Keybinds");
                    ui.selectable_value(
                        &mut self.active_tab,
                        ActiveTab::Layers,
                        format!(
                            "Fn Layers ({})",
                            self.engine
                                .config
                                .layers
                                .iter()
                                .filter(|l| l.enabled)
                                .count()
                        ),
                    );
                    ui.selectable_value(&mut self.active_tab, ActiveTab::Settings, "Settings");

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .button(RichText::new("Quit").color(COLOR_PAUSED))
                            .on_hover_text("Stop hotkey daemon and exit completely")
                            .clicked()
                        {
                            if let Some(proxy) = &self.proxy {
                                proxy.send_quit_daemon();
                            }
                            self.allow_quit = true;
                            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        }

                        let logs_btn = egui::Button::new(if self.show_logs {
                            RichText::new("Logs (On)").color(COLOR_INFO).strong()
                        } else {
                            RichText::new("Logs").color(TEXT_MUTED)
                        });
                        if ui.add(logs_btn).clicked() {
                            self.show_logs = !self.show_logs;
                        }
                    });
                });

                if self.active_tab == ActiveTab::Keybinds {
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut self.search_query)
                                .hint_text("Filter rules by name, trigger, or action...")
                                .desired_width(290.0),
                        );
                        if !self.search_query.is_empty() && ui.small_button("×").clicked() {
                            self.search_query.clear();
                        }

                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(
                                RichText::new(format!(
                                    "{} enabled / {} total rules across {} profile(s)",
                                    self.engine.config.enabled_rule_count(),
                                    self.engine.config.total_rule_count(),
                                    self.engine.config.profiles.len()
                                ))
                                .small()
                                .color(TEXT_MUTED),
                            );
                        });
                    });
                }
            });

        egui::TopBottomPanel::bottom("status_footer")
            .frame(
                egui::Frame::none()
                    .fill(BG_BASE)
                    .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                    .inner_margin(Margin::symmetric(14.0, 6.0)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(self.engine.backend_status())
                            .small()
                            .color(TEXT_MUTED),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if let Some(last) = &self.engine.last_triggered_rule {
                            ui.label(
                                RichText::new(format!(
                                    "Last fired (#{}): {}",
                                    self.engine.total_triggers_count, last
                                ))
                                .small()
                                .color(COLOR_INFO),
                            );
                        } else {
                            ui.label(
                                RichText::new(format!("Config: {}", self.config_path_display))
                                    .small()
                                    .color(TEXT_MUTED),
                            );
                        }
                    });
                });
                if let Some(msg) = &self.status_message {
                    ui.label(RichText::new(msg).small().color(Color32::LIGHT_GRAY));
                }
            });

        if self.show_logs {
            self.render_logs_panel(ctx);
        }

        egui::CentralPanel::default()
            .frame(
                egui::Frame::none()
                    .fill(BG_BASE)
                    .inner_margin(Margin::symmetric(14.0, 10.0)),
            )
            .show(ctx, |ui| {
                if !self.engine.warnings.is_empty() {
                    egui::Frame::none()
                        .fill(Color32::from_rgb(56, 34, 20))
                        .rounding(Rounding::same(8.0))
                        .stroke(Stroke::new(1.0_f32, COLOR_WARN))
                        .inner_margin(Margin::symmetric(12.0, 8.0))
                        .show(ui, |ui| {
                            for warn in &self.engine.warnings {
                                ui.label(RichText::new(format!("⚠ {}", warn)).color(COLOR_WARN));
                            }
                        });
                    ui.add_space(8.0);
                }

                match self.active_tab {
                    ActiveTab::Keybinds => self.render_keybinds_tab(ui),
                    ActiveTab::Layers => self.render_layers_tab(ui),
                    ActiveTab::Settings => self.render_settings_tab(ui),
                }
            });

        self.render_import_modal(ctx);
    }
}
