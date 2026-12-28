use std::collections::VecDeque;
use std::io::{self, BufRead, Write};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::thread;

use anyhow::Result;
use eframe::egui;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::backend::{FiredEvent, PlatformBackend};
use crate::config::AppConfig;
use crate::model::{Action, Modifiers};

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ActionEnvelope {
    action: Action,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GuiToDaemon {
    Sync { effective_enabled: bool },
    TestAction(Action),
    QuitDaemon,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DaemonToGui {
    SyncStatus(String),
    SyncWarn(String),
    SyncDone,
    TestOk(Option<String>),
    TestErr(String),
    Fired {
        rule_id: Option<Uuid>,
        label: String,
    },
    ActiveProfile(String),
    GlobalEnabled(bool),
    Focus,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GuiControlEvent {
    Focus,
    SetGlobalEnabled(bool),
    ActiveProfile(String),
}

fn escape_line(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            _ => out.push(ch),
        }
    }
    out
}

fn unescape_line(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('\\') => out.push('\\'),
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(ch);
        }
    }
    out
}

pub fn encode_gui_msg(msg: &GuiToDaemon) -> String {
    match msg {
        GuiToDaemon::Sync { effective_enabled } => format!("SYNC|{}\n", effective_enabled),
        GuiToDaemon::TestAction(action) => {
            let raw_toml = toml::to_string(&ActionEnvelope {
                action: action.clone(),
            })
            .unwrap_or_default();
            format!("TEST|{}\n", escape_line(&raw_toml))
        }
        GuiToDaemon::QuitDaemon => "QUIT\n".to_string(),
    }
}

pub fn decode_gui_msg(line: &str) -> Option<GuiToDaemon> {
    let trimmed = line.trim_end_matches(['\r', '\n']);
    if trimmed == "QUIT" {
        return Some(GuiToDaemon::QuitDaemon);
    }
    if let Some(rest) = trimmed.strip_prefix("SYNC|") {
        let effective_enabled = rest.trim() == "true";
        return Some(GuiToDaemon::Sync { effective_enabled });
    }
    if let Some(rest) = trimmed.strip_prefix("TEST|") {
        let raw_toml = unescape_line(rest);
        if let Ok(env) = toml::from_str::<ActionEnvelope>(&raw_toml) {
            return Some(GuiToDaemon::TestAction(env.action));
        }
    }
    None
}

pub fn encode_daemon_msg(msg: &DaemonToGui) -> String {
    match msg {
        DaemonToGui::SyncStatus(status) => format!("STATUS|{}\n", escape_line(status)),
        DaemonToGui::SyncWarn(warn) => format!("WARN|{}\n", escape_line(warn)),
        DaemonToGui::SyncDone => "SYNC_DONE\n".to_string(),
        DaemonToGui::TestOk(None) => "TEST_OK\n".to_string(),
        DaemonToGui::TestOk(Some(note)) => format!("TEST_OK|{}\n", escape_line(note)),
        DaemonToGui::TestErr(err) => format!("TEST_ERR|{}\n", escape_line(err)),
        DaemonToGui::Fired { rule_id, label } => {
            let id_str = rule_id.map(|u| u.to_string()).unwrap_or_default();
            format!("FIRED|{}|{}\n", id_str, escape_line(label))
        }
        DaemonToGui::ActiveProfile(name) => format!("PROFILE|{}\n", escape_line(name)),
        DaemonToGui::GlobalEnabled(enabled) => format!("GLOBAL|{}\n", enabled),
        DaemonToGui::Focus => "FOCUS\n".to_string(),
    }
}

pub fn decode_daemon_msg(line: &str) -> Option<DaemonToGui> {
    let trimmed = line.trim_end_matches(['\r', '\n']);
    if trimmed == "SYNC_DONE" {
        return Some(DaemonToGui::SyncDone);
    }
    if trimmed == "TEST_OK" {
        return Some(DaemonToGui::TestOk(None));
    }
    if let Some(rest) = trimmed.strip_prefix("TEST_OK|") {
        return Some(DaemonToGui::TestOk(Some(unescape_line(rest))));
    }
    if trimmed == "FOCUS" {
        return Some(DaemonToGui::Focus);
    }
    if let Some(rest) = trimmed.strip_prefix("STATUS|") {
        return Some(DaemonToGui::SyncStatus(unescape_line(rest)));
    }
    if let Some(rest) = trimmed.strip_prefix("WARN|") {
        return Some(DaemonToGui::SyncWarn(unescape_line(rest)));
    }
    if let Some(rest) = trimmed.strip_prefix("TEST_ERR|") {
        return Some(DaemonToGui::TestErr(unescape_line(rest)));
    }
    if let Some(rest) = trimmed.strip_prefix("FIRED|") {
        if let Some((id_part, label_part)) = rest.split_once('|') {
            let rule_id = if id_part.is_empty() {
                None
            } else {
                Uuid::parse_str(id_part).ok()
            };
            return Some(DaemonToGui::Fired {
                rule_id,
                label: unescape_line(label_part),
            });
        }
    }
    if let Some(rest) = trimmed.strip_prefix("PROFILE|") {
        return Some(DaemonToGui::ActiveProfile(unescape_line(rest)));
    }
    if let Some(rest) = trimmed.strip_prefix("GLOBAL|") {
        return Some(DaemonToGui::GlobalEnabled(rest.trim() == "true"));
    }
    None
}

pub struct DaemonProxyHandle {
    pub control_rx: Receiver<GuiControlEvent>,
    pub repaint_ctx: Arc<Mutex<Option<egui::Context>>>,
    stdout_lock: Arc<Mutex<io::Stdout>>,
}

impl DaemonProxyHandle {
    pub fn attach_repaint_ctx(&self, ctx: egui::Context) {
        if let Ok(mut guard) = self.repaint_ctx.lock() {
            *guard = Some(ctx);
        }
    }

    pub fn send_quit_daemon(&self) {
        if let Ok(mut out) = self.stdout_lock.lock() {
            let _ = out.write_all(encode_gui_msg(&GuiToDaemon::QuitDaemon).as_bytes());
            let _ = out.flush();
        }
    }
}

pub struct DaemonProxyBackend {
    stdout_lock: Arc<Mutex<io::Stdout>>,
    sync_rx: Receiver<(String, Vec<String>)>,
    test_rx: Receiver<Result<Option<String>, String>>,
    fired_queue: Arc<Mutex<VecDeque<FiredEvent>>>,
    active_profile: Arc<Mutex<String>>,
    status: String,
}

impl DaemonProxyBackend {
    pub fn connect() -> (Self, DaemonProxyHandle) {
        let stdout_lock = Arc::new(Mutex::new(io::stdout()));
        let (sync_tx, sync_rx) = mpsc::channel();
        let (test_tx, test_rx) = mpsc::channel();
        let (control_tx, control_rx) = mpsc::channel();
        let fired_queue = Arc::new(Mutex::new(VecDeque::new()));
        let active_profile = Arc::new(Mutex::new(String::from("Global")));
        let repaint_ctx: Arc<Mutex<Option<egui::Context>>> = Arc::new(Mutex::new(None));

        let fired_ref = Arc::clone(&fired_queue);
        let profile_ref = Arc::clone(&active_profile);
        let ctx_ref = Arc::clone(&repaint_ctx);

        let request_repaint = move || {
            if let Ok(guard) = ctx_ref.lock() {
                if let Some(ctx) = &*guard {
                    ctx.request_repaint();
                }
            }
        };

        thread::Builder::new()
            .name("gui-ipc-reader".to_string())
            .spawn(move || {
                let stdin = io::stdin();
                let mut current_status = String::from("Connected to Hotkeys Daemon");
                let mut current_warnings = Vec::new();

                for line in stdin.lock().lines().map_while(Result::ok) {
                    let Some(msg) = decode_daemon_msg(&line) else {
                        continue;
                    };
                    match msg {
                        DaemonToGui::SyncStatus(s) => {
                            current_status = s;
                        }
                        DaemonToGui::SyncWarn(w) => {
                            current_warnings.push(w);
                        }
                        DaemonToGui::SyncDone => {
                            let warns = std::mem::take(&mut current_warnings);
                            let _ = sync_tx.send((current_status.clone(), warns));
                        }
                        DaemonToGui::TestOk(note) => {
                            let _ = test_tx.send(Ok(note));
                        }
                        DaemonToGui::TestErr(e) => {
                            let _ = test_tx.send(Err(e));
                        }
                        DaemonToGui::Fired { rule_id, label } => {
                            if let Ok(mut q) = fired_ref.lock() {
                                q.push_back(FiredEvent { rule_id, label });
                            }
                            request_repaint();
                        }
                        DaemonToGui::ActiveProfile(name) => {
                            if let Ok(mut p) = profile_ref.lock() {
                                *p = name.clone();
                            }
                            let _ = control_tx.send(GuiControlEvent::ActiveProfile(name));
                            request_repaint();
                        }
                        DaemonToGui::GlobalEnabled(enabled) => {
                            let _ = control_tx.send(GuiControlEvent::SetGlobalEnabled(enabled));
                            request_repaint();
                        }
                        DaemonToGui::Focus => {
                            let _ = control_tx.send(GuiControlEvent::Focus);
                            request_repaint();
                        }
                    }
                }
            })
            .ok();

        let backend = Self {
            stdout_lock: Arc::clone(&stdout_lock),
            sync_rx,
            test_rx,
            fired_queue,
            active_profile,
            status: "Connected to Hotkeys Daemon".to_string(),
        };

        let handle = DaemonProxyHandle {
            control_rx,
            repaint_ctx,
            stdout_lock,
        };

        (backend, handle)
    }
}

impl PlatformBackend for DaemonProxyBackend {
    fn apply_config(
        &mut self,
        _config: &AppConfig,
        effective_enabled: bool,
    ) -> Result<Vec<String>> {
        if let Ok(mut out) = self.stdout_lock.lock() {
            let msg = encode_gui_msg(&GuiToDaemon::Sync { effective_enabled });
            out.write_all(msg.as_bytes())?;
            out.flush()?;
        }

        if let Ok((status, warnings)) = self.sync_rx.recv_timeout(std::time::Duration::from_secs(2))
        {
            self.status = status;
            return Ok(warnings);
        }

        Ok(Vec::new())
    }

    fn poll_and_dispatch(&mut self) -> Result<Vec<FiredEvent>> {
        let mut fired = Vec::new();
        if let Ok(mut q) = self.fired_queue.lock() {
            while let Some(ev) = q.pop_front() {
                fired.push(ev);
            }
        }
        Ok(fired)
    }

    fn execute_action(
        &mut self,
        action: &Action,
        _held_trigger_mods: Option<Modifiers>,
    ) -> Result<Option<String>> {
        if let Ok(mut out) = self.stdout_lock.lock() {
            let msg = encode_gui_msg(&GuiToDaemon::TestAction(action.clone()));
            out.write_all(msg.as_bytes())?;
            out.flush()?;
        }
        if let Ok(res) = self
            .test_rx
            .recv_timeout(std::time::Duration::from_secs(12))
        {
            return res.map_err(|e| anyhow::anyhow!(e));
        }
        Ok(None)
    }

    fn active_profile_name(&self) -> String {
        self.active_profile
            .lock()
            .map(|p| p.clone())
            .unwrap_or_else(|_| String::from("Global"))
    }

    fn status_summary(&self) -> String {
        self.status.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{KeyCombo, LogicalKey, MacroStep, SystemCommand};

    #[test]
    fn test_gui_to_daemon_roundtrip() {
        let text_action = Action::TypeText {
            text: "line1; with | pipes\nline2\\end".to_string(),
        };
        let msg = GuiToDaemon::TestAction(text_action);
        assert_eq!(decode_gui_msg(&encode_gui_msg(&msg)), Some(msg));

        let macro_action = Action::Macro {
            steps: vec![
                MacroStep::KeyCombo {
                    combo: KeyCombo::new(Modifiers::new(true, false, false, false), LogicalKey::C),
                },
                MacroStep::DelayMs { ms: 75 },
            ],
        };
        let msg2 = GuiToDaemon::TestAction(macro_action);
        assert_eq!(decode_gui_msg(&encode_gui_msg(&msg2)), Some(msg2));

        let sys_msg = GuiToDaemon::TestAction(Action::System {
            command: SystemCommand::MicMute,
        });
        assert_eq!(decode_gui_msg(&encode_gui_msg(&sys_msg)), Some(sys_msg));

        let sync = GuiToDaemon::Sync {
            effective_enabled: true,
        };
        assert_eq!(decode_gui_msg(&encode_gui_msg(&sync)), Some(sync));
    }

    #[test]
    fn test_daemon_to_gui_roundtrip() {
        let id = Uuid::new_v4();
        let fired = DaemonToGui::Fired {
            rule_id: Some(id),
            label: "Mic Toggle (Ctrl + Alt + M -> Mic Mute)".to_string(),
        };
        assert_eq!(decode_daemon_msg(&encode_daemon_msg(&fired)), Some(fired));

        let fired_layer = DaemonToGui::Fired {
            rule_id: None,
            label: "Menu / Fn Layer: Play / Pause".to_string(),
        };
        assert_eq!(
            decode_daemon_msg(&encode_daemon_msg(&fired_layer)),
            Some(fired_layer)
        );

        let prof = DaemonToGui::ActiveProfile("VS Code".to_string());
        assert_eq!(decode_daemon_msg(&encode_daemon_msg(&prof)), Some(prof));

        let ok = DaemonToGui::TestOk(Some("Mic Muted".to_string()));
        assert_eq!(decode_daemon_msg(&encode_daemon_msg(&ok)), Some(ok));
    }
}
