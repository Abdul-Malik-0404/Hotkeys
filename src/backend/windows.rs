use std::collections::VecDeque;
#[cfg(target_os = "windows")]
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
#[cfg(target_os = "windows")]
use std::mem::{size_of, zeroed};
#[cfg(target_os = "windows")]
use std::ptr::{null, null_mut};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

use anyhow::Result;
use uuid::Uuid;

#[cfg(target_os = "windows")]
use crate::backend::keymap::from_win32_vk;
use crate::backend::{keymap::to_win32_vk, FiredEvent, PlatformBackend};
use crate::config::AppConfig;
use crate::model::{Action, LogicalKey, Modifiers};
#[cfg(target_os = "windows")]
use crate::model::{HoldLayer, KeyCombo, KeybindRule, MacroStep, SystemCommand};
#[cfg(target_os = "windows")]
use crate::osd::OsdController;

const WM_HOTKEY: u32 = 0x0312;
const WM_QUIT: u32 = 0x0012;
const WM_APP_WAKE: u32 = 0x8001;
const WM_APP_FG_CHANGED: u32 = 0x8004;
const PM_NOREMOVE: u32 = 0x0000;

const MOD_ALT: u32 = 0x0001;
const MOD_CONTROL: u32 = 0x0002;
const MOD_SHIFT: u32 = 0x0004;
const MOD_WIN: u32 = 0x0008;
const MOD_NOREPEAT: u32 = 0x4000;

const INPUT_KEYBOARD: u32 = 1;
const KEYEVENTF_EXTENDEDKEY: u32 = 0x0001;
const KEYEVENTF_KEYUP: u32 = 0x0002;
const KEYEVENTF_UNICODE: u32 = 0x0004;

const VK_RETURN: u16 = 0x0D;
const VK_SHIFT: u16 = 0x10;
const VK_CONTROL: u16 = 0x11;
const VK_MENU: u16 = 0x12; // Alt
const VK_LWIN: u16 = 0x5B;

const WH_KEYBOARD_LL: i32 = 13;
const WM_KEYDOWN: u32 = 0x0100;
const WM_KEYUP: u32 = 0x0101;
const WM_SYSKEYDOWN: u32 = 0x0104;
const WM_SYSKEYUP: u32 = 0x0105;
const LLKHF_INJECTED: u32 = 0x10;

const EVENT_SYSTEM_FOREGROUND: u32 = 0x0003;
const WINEVENT_OUTOFCONTEXT: u32 = 0x0000;
const WINEVENT_SKIPOWNPROCESS: u32 = 0x0002;

const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
const SW_SHOWNORMAL: i32 = 1;
const HWND_BROADCAST: *mut c_void = 0xFFFFusize as *mut c_void;
const WM_SYSCOMMAND: u32 = 0x0112;
const SC_MONITORPOWER: usize = 0xF170;

#[repr(C)]
#[derive(Copy, Clone)]
struct Point {
    x: i32,
    y: i32,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct Msg {
    hwnd: *mut c_void,
    message: u32,
    w_param: usize,
    l_param: isize,
    time: u32,
    pt: Point,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct MouseInput {
    dx: i32,
    dy: i32,
    mouse_data: u32,
    dw_flags: u32,
    time: u32,
    dw_extra_info: usize,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct KeybdInput {
    w_vk: u16,
    w_scan: u16,
    dw_flags: u32,
    time: u32,
    dw_extra_info: usize,
}

#[repr(C)]
#[derive(Copy, Clone)]
union InputUnion {
    mi: MouseInput,
    ki: KeybdInput,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct Input {
    r#type: u32,
    u: InputUnion,
}

#[repr(C)]
struct KbdLlHookStruct {
    vk_code: u32,
    scan_code: u32,
    flags: u32,
    time: u32,
    dw_extra_info: usize,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct Guid {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

#[cfg(target_os = "windows")]
type WinEventProc = extern "system" fn(
    h_win_event_hook: *mut c_void,
    event: u32,
    hwnd: *mut c_void,
    id_object: i32,
    id_child: i32,
    dw_event_thread: u32,
    dwms_event_time: u32,
);

#[cfg(target_os = "windows")]
type HookProc = extern "system" fn(n_code: i32, w_param: usize, l_param: isize) -> isize;

#[cfg(target_os = "windows")]
#[link(name = "kernel32")]
extern "system" {
    fn GetCurrentThreadId() -> u32;
    fn GetLastError() -> u32;
    fn OpenProcess(
        dw_desired_access: u32,
        b_inherit_handle: i32,
        dw_process_id: u32,
    ) -> *mut c_void;
    fn QueryFullProcessImageNameW(
        h_process: *mut c_void,
        dw_flags: u32,
        lp_exe_name: *mut u16,
        lpdw_size: *mut u32,
    ) -> i32;
    fn CloseHandle(h_object: *mut c_void) -> i32;
}

#[cfg(target_os = "windows")]
#[link(name = "user32")]
extern "system" {
    fn RegisterHotKey(hwnd: *mut c_void, id: i32, fs_modifiers: u32, vk: u32) -> i32;
    fn UnregisterHotKey(hwnd: *mut c_void, id: i32) -> i32;
    fn GetMessageW(
        lp_msg: *mut Msg,
        hwnd: *mut c_void,
        w_msg_filter_min: u32,
        w_msg_filter_max: u32,
    ) -> i32;
    fn PeekMessageW(
        lp_msg: *mut Msg,
        hwnd: *mut c_void,
        w_msg_filter_min: u32,
        w_msg_filter_max: u32,
        w_remove_msg: u32,
    ) -> i32;
    fn PostThreadMessageW(id_thread: u32, msg: u32, w_param: usize, l_param: isize) -> i32;
    fn GetAsyncKeyState(v_key: i32) -> i16;
    fn MapVirtualKeyW(u_code: u32, u_map_type: u32) -> u32;
    fn SendInput(c_inputs: u32, p_inputs: *const Input, cb_size: i32) -> u32;
    fn SetWindowsHookExW(
        id_hook: i32,
        lpfn: HookProc,
        hmod: *mut c_void,
        dw_thread_id: u32,
    ) -> *mut c_void;
    fn UnhookWindowsHookEx(hhk: *mut c_void) -> i32;
    fn CallNextHookEx(hhk: *mut c_void, n_code: i32, w_param: usize, l_param: isize) -> isize;
    fn SetWinEventHook(
        event_min: u32,
        event_max: u32,
        hmod_win_event_prof: *mut c_void,
        pfn_win_event_proc: WinEventProc,
        id_process: u32,
        id_thread: u32,
        dw_flags: u32,
    ) -> *mut c_void;
    fn UnhookWinEvent(h_win_event_hook: *mut c_void) -> i32;
    fn GetForegroundWindow() -> *mut c_void;
    fn GetWindowThreadProcessId(hwnd: *mut c_void, lpdw_process_id: *mut u32) -> u32;
    fn LockWorkStation() -> i32;
    fn SendMessageW(hwnd: *mut c_void, msg: u32, w_param: usize, l_param: isize) -> isize;
}

#[cfg(target_os = "windows")]
#[link(name = "shell32")]
extern "system" {
    fn ShellExecuteW(
        hwnd: *mut c_void,
        lp_operation: *const u16,
        lp_file: *const u16,
        lp_parameters: *const u16,
        lp_directory: *const u16,
        n_show_cmd: i32,
    ) -> isize;
}

#[cfg(target_os = "windows")]
#[link(name = "ole32")]
extern "system" {
    fn CoInitializeEx(pv_reserved: *mut c_void, dw_co_init: u32) -> i32;
    fn CoUninitialize();
    fn CoCreateInstance(
        rclsid: *const Guid,
        p_unk_outer: *mut c_void,
        dw_cls_context: u32,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> i32;
}

enum WorkerCommand {
    ApplyConfig {
        config: AppConfig,
        effective_enabled: bool,
        reply_tx: Sender<(Vec<String>, usize, String)>,
    },
    ExecuteAction {
        action: Action,
        held_trigger_mods: Option<Modifiers>,
        reply_tx: Sender<Result<Option<String>>>,
    },
    Shutdown,
}

#[allow(dead_code)]
struct ActionJob {
    rule_id: Option<Uuid>,
    label: String,
    osd_title: String,
    action: Action,
    held_trigger_mods: Option<Modifiers>,
    reply_tx: Option<Sender<Result<Option<String>>>>,
}

#[cfg(target_os = "windows")]
#[derive(Default)]
struct LayerRuntimeState {
    enabled: bool,
    layers: Vec<HoldLayer>,
    active_hold_vk: Option<u16>,
    active_layer_idx: Option<usize>,
    layer_used: bool,
    suppressed_vks: HashSet<u16>,
    action_tx: Option<Sender<ActionJob>>,
}

#[cfg(target_os = "windows")]
fn layer_state() -> &'static Mutex<LayerRuntimeState> {
    static STATE: std::sync::OnceLock<Mutex<LayerRuntimeState>> = std::sync::OnceLock::new();
    STATE.get_or_init(|| Mutex::new(LayerRuntimeState::default()))
}

#[cfg(target_os = "windows")]
fn worker_tid_slot() -> &'static std::sync::atomic::AtomicU32 {
    static TID: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    &TID
}

#[cfg(target_os = "windows")]
extern "system" fn fg_event_proc(
    _hook: *mut c_void,
    event: u32,
    _hwnd: *mut c_void,
    _id_object: i32,
    _id_child: i32,
    _thread: u32,
    _time: u32,
) {
    if event == EVENT_SYSTEM_FOREGROUND {
        let tid = worker_tid_slot().load(std::sync::atomic::Ordering::Relaxed);
        if tid != 0 {
            unsafe {
                PostThreadMessageW(tid, WM_APP_FG_CHANGED, 0, 0);
            }
        }
    }
}

#[cfg(target_os = "windows")]
extern "system" fn low_level_keyboard_proc(n_code: i32, w_param: usize, l_param: isize) -> isize {
    if n_code >= 0 && l_param != 0 {
        let info = unsafe { &*(l_param as *const KbdLlHookStruct) };
        if (info.flags & LLKHF_INJECTED) == 0 {
            let msg = w_param as u32;
            let is_down = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;
            let is_up = msg == WM_KEYUP || msg == WM_SYSKEYUP;
            let vk = info.vk_code as u16;

            if let Ok(mut st) = layer_state().lock() {
                if st.enabled && !st.layers.is_empty() {
                    if is_up && st.suppressed_vks.remove(&vk) {
                        return 1;
                    }

                    // Release of active hold key
                    if is_up && st.active_hold_vk == Some(vk) {
                        let used = st.layer_used;
                        let layer_idx = st.active_layer_idx.take();
                        st.active_hold_vk = None;
                        st.layer_used = false;
                        if !used {
                            if let Some(idx) = layer_idx {
                                if let Some(layer) = st.layers.get(idx) {
                                    if let Some(tap) = layer.tap_action.clone() {
                                        if let Some(tx) = &st.action_tx {
                                            let _ = tx.send(ActionJob {
                                                rule_id: None,
                                                label: format!("{} (tap -> {})", layer.name, tap),
                                                osd_title: layer.name.clone(),
                                                action: tap,
                                                held_trigger_mods: None,
                                                reply_tx: None,
                                            });
                                        }
                                    }
                                }
                            }
                        }
                        return 1;
                    }

                    // Press of an active layer's hold key
                    if is_down {
                        if st.active_hold_vk == Some(vk) {
                            return 1; // suppress repeat
                        }
                        if st.active_hold_vk.is_none() {
                            if let Some(logical) = from_win32_vk(vk) {
                                if let Some(idx) = st
                                    .layers
                                    .iter()
                                    .position(|l| l.enabled && l.hold_key == logical)
                                {
                                    st.active_hold_vk = Some(vk);
                                    st.active_layer_idx = Some(idx);
                                    st.layer_used = false;
                                    return 1;
                                }
                            }
                        } else if let Some(idx) = st.active_layer_idx {
                            if let Some(logical) = from_win32_vk(vk) {
                                let matched = st.layers.get(idx).and_then(|layer| {
                                    layer
                                        .bindings
                                        .iter()
                                        .find(|b| b.enabled && b.key == logical)
                                        .map(|b| {
                                            (layer.name.clone(), b.name.clone(), b.action.clone())
                                        })
                                });
                                if let Some((layer_name, binding_name, action)) = matched {
                                    st.layer_used = true;
                                    st.suppressed_vks.insert(vk);
                                    if let Some(tx) = &st.action_tx {
                                        let _ = tx.send(ActionJob {
                                            rule_id: None,
                                            label: format!(
                                                "{}: {} ({} -> {})",
                                                layer_name, binding_name, logical, action
                                            ),
                                            osd_title: binding_name,
                                            action,
                                            held_trigger_mods: None,
                                            reply_tx: None,
                                        });
                                    }
                                    return 1;
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    unsafe { CallNextHookEx(null_mut(), n_code, w_param, l_param) }
}

pub struct WindowsBackend {
    cmd_tx: Sender<WorkerCommand>,
    worker_thread_id: u32,
    worker_handle: Option<JoinHandle<()>>,
    fired_queue: Arc<Mutex<VecDeque<FiredEvent>>>,
    wake_tx: Arc<Mutex<Option<Sender<()>>>>,
    active_profile: Arc<Mutex<String>>,
    active_count: usize,
}

impl Default for WindowsBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl WindowsBackend {
    pub fn new() -> Self {
        let (cmd_tx, cmd_rx) = mpsc::channel();
        let (tid_tx, tid_rx) = mpsc::channel();
        let fired_queue = Arc::new(Mutex::new(VecDeque::new()));
        let worker_fired = Arc::clone(&fired_queue);
        let wake_tx: Arc<Mutex<Option<Sender<()>>>> = Arc::new(Mutex::new(None));
        let worker_wake = Arc::clone(&wake_tx);
        let active_profile = Arc::new(Mutex::new(String::from("Global")));
        let worker_profile = Arc::clone(&active_profile);

        let worker_handle = thread::Builder::new()
            .name("win32-hotkey-pump".to_string())
            .spawn(move || {
                Self::run_worker(cmd_rx, tid_tx, worker_fired, worker_wake, worker_profile);
            })
            .ok();

        let worker_thread_id = tid_rx.recv().unwrap_or(0);
        log::info!(
            "WindowsBackend initialized with dedicated message-pump thread (tid={})",
            worker_thread_id
        );

        Self {
            cmd_tx,
            worker_thread_id,
            worker_handle,
            fired_queue,
            wake_tx,
            active_profile,
            active_count: 0,
        }
    }

    fn wake_worker(&self) {
        #[cfg(target_os = "windows")]
        if self.worker_thread_id != 0 {
            let ok = unsafe { PostThreadMessageW(self.worker_thread_id, WM_APP_WAKE, 0, 0) };
            if ok == 0 {
                log::warn!("PostThreadMessageW(WM_APP_WAKE) failed (err={})", unsafe {
                    GetLastError()
                });
            }
        }
    }

    #[cfg(target_os = "windows")]
    fn foreground_exe_name() -> Option<String> {
        unsafe {
            let hwnd = GetForegroundWindow();
            if hwnd.is_null() {
                return None;
            }
            let mut pid: u32 = 0;
            GetWindowThreadProcessId(hwnd, &mut pid);
            if pid == 0 {
                return None;
            }
            let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if process.is_null() {
                return None;
            }
            let mut buf = [0u16; 512];
            let mut size = buf.len() as u32;
            let ok = QueryFullProcessImageNameW(process, 0, buf.as_mut_ptr(), &mut size);
            CloseHandle(process);
            if ok == 0 || size == 0 {
                return None;
            }
            let full = String::from_utf16_lossy(&buf[..size as usize]);
            std::path::Path::new(&full)
                .file_name()
                .and_then(|s| s.to_str())
                .map(|s| s.to_string())
        }
    }

    #[cfg(target_os = "windows")]
    fn spawn_action_executor(
        fired_queue: Arc<Mutex<VecDeque<FiredEvent>>>,
        wake_tx: Arc<Mutex<Option<Sender<()>>>>,
        osd: OsdController,
    ) -> (Sender<ActionJob>, Option<JoinHandle<()>>) {
        let (tx, rx): (Sender<ActionJob>, Receiver<ActionJob>) = mpsc::channel();
        let handle = thread::Builder::new()
            .name("action-executor".to_string())
            .spawn(move || {
                while let Ok(job) = rx.recv() {
                    let res = Self::execute_action_win32(&job.action, job.held_trigger_mods);
                    match &res {
                        Ok(Some(msg)) => {
                            osd.show(&job.osd_title, msg);
                        }
                        Ok(None) => {
                            if !Self::is_quiet_action(&job.action) {
                                osd.show(&job.osd_title, &job.action.short_label());
                            }
                        }
                        Err(err) => {
                            log::error!("Action '{}' failed: {}", job.label, err);
                            osd.show(&job.osd_title, "Action failed (check logs)");
                        }
                    }
                    if let Some(reply) = job.reply_tx {
                        let _ = reply.send(res);
                    } else {
                        if let Ok(mut q) = fired_queue.lock() {
                            q.push_back(FiredEvent {
                                rule_id: job.rule_id,
                                label: job.label,
                            });
                        }
                        if let Ok(guard) = wake_tx.lock() {
                            if let Some(w) = &*guard {
                                let _ = w.send(());
                            }
                        }
                    }
                }
            })
            .ok();
        (tx, handle)
    }

    #[cfg(target_os = "windows")]
    fn is_quiet_action(action: &Action) -> bool {
        matches!(
            action,
            Action::KeyCombo { combo } if combo.key == LogicalKey::ContextMenu && combo.modifiers.is_empty()
        )
    }

    #[cfg(target_os = "windows")]
    fn run_worker(
        cmd_rx: Receiver<WorkerCommand>,
        tid_tx: Sender<u32>,
        fired_queue: Arc<Mutex<VecDeque<FiredEvent>>>,
        wake_tx: Arc<Mutex<Option<Sender<()>>>>,
        active_profile: Arc<Mutex<String>>,
    ) {
        let mut msg: Msg = unsafe { zeroed() };
        unsafe {
            PeekMessageW(&mut msg, null_mut(), 0, 0, PM_NOREMOVE);
        }
        let tid = unsafe { GetCurrentThreadId() };
        worker_tid_slot().store(tid, std::sync::atomic::Ordering::Relaxed);
        let _ = tid_tx.send(tid);
        log::info!("Win32 hotkey worker thread started (tid={})", tid);

        let osd = OsdController::new(true);
        let (action_tx, action_handle) = Self::spawn_action_executor(
            Arc::clone(&fired_queue),
            Arc::clone(&wake_tx),
            osd.clone(),
        );

        if let Ok(mut st) = layer_state().lock() {
            st.action_tx = Some(action_tx.clone());
        }

        let mut registered: HashMap<i32, KeybindRule> = HashMap::new();
        let mut current_config = AppConfig::default();
        let mut effective_enabled = true;
        let mut kb_hook: *mut c_void = null_mut();
        let mut fg_hook: *mut c_void = null_mut();

        let sync_hooks = |cfg: &AppConfig,
                          enabled: bool,
                          kb_hook: &mut *mut c_void,
                          fg_hook: &mut *mut c_void| {
            let need_kb_hook = enabled && cfg.layers.iter().any(|l| l.enabled);
            if need_kb_hook && kb_hook.is_null() {
                *kb_hook = unsafe {
                    SetWindowsHookExW(WH_KEYBOARD_LL, low_level_keyboard_proc, null_mut(), 0)
                };
                if kb_hook.is_null() {
                    log::warn!(
                        "SetWindowsHookExW(WH_KEYBOARD_LL) failed (err={})",
                        unsafe { GetLastError() }
                    );
                } else {
                    log::info!("Installed WH_KEYBOARD_LL hook for hold-key Fn layers");
                }
            } else if !need_kb_hook && !kb_hook.is_null() {
                unsafe {
                    UnhookWindowsHookEx(*kb_hook);
                }
                *kb_hook = null_mut();
                log::info!("Removed WH_KEYBOARD_LL hook");
            }

            let need_fg_hook = enabled && cfg.profiles.iter().any(|p| p.enabled && !p.is_global());
            if need_fg_hook && fg_hook.is_null() {
                *fg_hook = unsafe {
                    SetWinEventHook(
                        EVENT_SYSTEM_FOREGROUND,
                        EVENT_SYSTEM_FOREGROUND,
                        null_mut(),
                        fg_event_proc,
                        0,
                        0,
                        WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
                    )
                };
                if !fg_hook.is_null() {
                    log::info!("Installed foreground-window hook for per-app profiles");
                }
            } else if !need_fg_hook && !fg_hook.is_null() {
                unsafe {
                    UnhookWinEvent(*fg_hook);
                }
                *fg_hook = null_mut();
                log::info!("Removed foreground-window hook");
            }
        };

        let apply_for_foreground = |cfg: &AppConfig,
                                    enabled: bool,
                                    registered: &mut HashMap<i32, KeybindRule>,
                                    announce_change: bool|
         -> (Vec<String>, String) {
            let fg_exe = if cfg.profiles.iter().any(|p| p.enabled && !p.is_global()) {
                Self::foreground_exe_name()
            } else {
                None
            };
            let (profile_name, resolved_rules) = cfg.resolve_rules_for_app(fg_exe.as_deref());
            let prev = active_profile.lock().map(|g| g.clone()).unwrap_or_default();
            if let Ok(mut g) = active_profile.lock() {
                *g = profile_name.clone();
            }

            let warnings = Self::worker_apply_rules(registered, &resolved_rules, enabled);
            if announce_change && profile_name != prev {
                log::info!(
                    "Active profile switched: '{}' -> '{}' (foreground app: {:?})",
                    prev,
                    profile_name,
                    fg_exe
                );
                osd.show("Profile Switched", &profile_name);
                if let Ok(guard) = wake_tx.lock() {
                    if let Some(w) = &*guard {
                        let _ = w.send(());
                    }
                }
            }
            (warnings, profile_name)
        };

        loop {
            while let Ok(cmd) = cmd_rx.try_recv() {
                match cmd {
                    WorkerCommand::ApplyConfig {
                        config,
                        effective_enabled: enabled,
                        reply_tx,
                    } => {
                        current_config = config;
                        effective_enabled = enabled;
                        osd.set_enabled(current_config.osd_enabled);

                        if let Ok(mut st) = layer_state().lock() {
                            st.enabled = enabled;
                            st.layers = current_config.layers.clone();
                            st.active_hold_vk = None;
                            st.active_layer_idx = None;
                            st.layer_used = false;
                            st.suppressed_vks.clear();
                        }

                        sync_hooks(&current_config, enabled, &mut kb_hook, &mut fg_hook);
                        let (warnings, profile_name) =
                            apply_for_foreground(&current_config, enabled, &mut registered, false);
                        let _ = reply_tx.send((warnings, registered.len(), profile_name));
                    }
                    WorkerCommand::ExecuteAction {
                        action,
                        held_trigger_mods,
                        reply_tx,
                    } => {
                        let _ = action_tx.send(ActionJob {
                            rule_id: None,
                            label: format!("Test: {}", action),
                            osd_title: "Test Action".to_string(),
                            action,
                            held_trigger_mods,
                            reply_tx: Some(reply_tx),
                        });
                    }
                    WorkerCommand::Shutdown => {
                        Self::worker_unregister_all(&mut registered);
                        if !kb_hook.is_null() {
                            unsafe { UnhookWindowsHookEx(kb_hook) };
                        }
                        if !fg_hook.is_null() {
                            unsafe { UnhookWinEvent(fg_hook) };
                        }
                        osd.shutdown();
                        drop(action_tx);
                        if let Some(h) = action_handle {
                            let _ = h.join();
                        }
                        log::info!("Win32 hotkey worker shutting down");
                        return;
                    }
                }
            }

            let ret = unsafe { GetMessageW(&mut msg, null_mut(), 0, 0) };
            if ret <= 0 {
                if ret < 0 {
                    log::error!("GetMessageW returned -1 (err={})", unsafe {
                        GetLastError()
                    });
                }
                break;
            }

            match msg.message {
                WM_HOTKEY => {
                    let id = msg.w_param as i32;
                    if effective_enabled {
                        if let Some(rule) = registered.get(&id).cloned() {
                            log::info!(
                                "WM_HOTKEY received (id={}, rule='{}', {} -> {})",
                                id,
                                rule.name,
                                rule.trigger,
                                rule.action
                            );
                            let _ = action_tx.send(ActionJob {
                                rule_id: Some(rule.id),
                                label: format!(
                                    "{} ({} -> {})",
                                    rule.name, rule.trigger, rule.action
                                ),
                                osd_title: rule.name.clone(),
                                action: rule.action,
                                held_trigger_mods: Some(rule.trigger.modifiers),
                                reply_tx: None,
                            });
                        } else {
                            log::warn!("WM_HOTKEY received for unknown id={}", id);
                        }
                    }
                }
                WM_APP_FG_CHANGED => {
                    if effective_enabled {
                        let _ = apply_for_foreground(
                            &current_config,
                            effective_enabled,
                            &mut registered,
                            true,
                        );
                    }
                }
                WM_APP_WAKE => {}
                WM_QUIT => break,
                _ => {}
            }
        }

        Self::worker_unregister_all(&mut registered);
        if !kb_hook.is_null() {
            unsafe { UnhookWindowsHookEx(kb_hook) };
        }
        if !fg_hook.is_null() {
            unsafe { UnhookWinEvent(fg_hook) };
        }
        osd.shutdown();
    }

    #[cfg(not(target_os = "windows"))]
    fn run_worker(
        cmd_rx: Receiver<WorkerCommand>,
        tid_tx: Sender<u32>,
        _fired_queue: Arc<Mutex<VecDeque<FiredEvent>>>,
        _wake_tx: Arc<Mutex<Option<Sender<()>>>>,
        _active_profile: Arc<Mutex<String>>,
    ) {
        let _ = tid_tx.send(0);
        while let Ok(cmd) = cmd_rx.recv() {
            match cmd {
                WorkerCommand::ApplyConfig { reply_tx, .. } => {
                    let _ = reply_tx.send((Vec::new(), 0, String::from("Global")));
                }
                WorkerCommand::ExecuteAction { reply_tx, .. } => {
                    let _ = reply_tx.send(Ok(None));
                }
                WorkerCommand::Shutdown => break,
            }
        }
    }

    #[cfg(target_os = "windows")]
    fn worker_unregister_all(registered: &mut HashMap<i32, KeybindRule>) {
        if !registered.is_empty() {
            log::debug!(
                "Unregistering {} active Windows hotkey(s)",
                registered.len()
            );
        }
        for &id in registered.keys() {
            unsafe {
                UnregisterHotKey(null_mut(), id);
            }
        }
        registered.clear();
    }

    #[cfg(target_os = "windows")]
    fn worker_apply_rules(
        registered: &mut HashMap<i32, KeybindRule>,
        rules: &[KeybindRule],
        global_enabled: bool,
    ) -> Vec<String> {
        Self::worker_unregister_all(registered);
        let mut warnings = Vec::new();

        if !global_enabled {
            log::info!("Global hotkeys paused; 0 shortcuts registered");
            return warnings;
        }

        for (index, rule) in rules.iter().filter(|r| r.enabled).enumerate() {
            let hotkey_id = (index as i32) + 1;
            let fs_mods = Self::win32_modifiers(rule.trigger.modifiers);
            let vk = to_win32_vk(rule.trigger.key) as u32;

            let ok = unsafe { RegisterHotKey(null_mut(), hotkey_id, fs_mods, vk) };
            if ok == 0 {
                let err_code = unsafe { GetLastError() };
                let msg = format!(
                    "Failed to register '{}' for rule '{}' (Win32 error {})",
                    rule.trigger, rule.name, err_code
                );
                log::warn!("{}", msg);
                warnings.push(msg);
            } else {
                log::info!(
                    "Registered hotkey id={}: '{}' ({} -> {})",
                    hotkey_id,
                    rule.name,
                    rule.trigger,
                    rule.action
                );
                registered.insert(hotkey_id, rule.clone());
            }
        }

        warnings
    }

    pub fn is_media_or_volume_key(key: LogicalKey) -> bool {
        matches!(
            key,
            LogicalKey::MediaPlayPause
                | LogicalKey::MediaNextTrack
                | LogicalKey::MediaPrevTrack
                | LogicalKey::MediaStop
                | LogicalKey::VolumeUp
                | LogicalKey::VolumeDown
                | LogicalKey::VolumeMute
        )
    }

    pub fn is_extended_vk(vk: u16) -> bool {
        matches!(
            vk,
            0x21..=0x28 // PageUp, PageDown, End, Home, ArrowLeft..ArrowDown
                | 0x2C // PrintScreen
                | 0x2D // Insert
                | 0x2E // Delete
                | 0x5B // VK_LWIN
                | 0x5D // VK_APPS (ContextMenu)
                | 0xAD..=0xB3 // Volume & Media keys
        )
    }

    #[allow(dead_code)]
    fn build_key_event(vk: u16, scan: u16, key_up: bool) -> Input {
        let mut flags = if Self::is_extended_vk(vk) {
            KEYEVENTF_EXTENDEDKEY
        } else {
            0
        };
        if key_up {
            flags |= KEYEVENTF_KEYUP;
        }
        Input {
            r#type: INPUT_KEYBOARD,
            u: InputUnion {
                ki: KeybdInput {
                    w_vk: vk,
                    w_scan: scan,
                    dw_flags: flags,
                    time: 0,
                    dw_extra_info: 0,
                },
            },
        }
    }

    #[cfg(target_os = "windows")]
    fn is_vk_physically_down(vk: u16) -> bool {
        (unsafe { GetAsyncKeyState(vk as i32) } as u16 & 0x8000) != 0
    }

    #[cfg(target_os = "windows")]
    fn send_combo_win32(combo: &KeyCombo, held_trigger_mods: Option<Modifiers>) -> Result<()> {
        let mut inputs = Vec::with_capacity(12);
        let target_is_bare_media =
            Self::is_media_or_volume_key(combo.key) && combo.modifiers.is_empty();

        let make_event = |vk: u16, key_up: bool| {
            let scan = unsafe { MapVirtualKeyW(vk as u32, 0) } as u16;
            Self::build_key_event(vk, scan, key_up)
        };

        if !target_is_bare_media {
            if let Some(held) = held_trigger_mods {
                if held.ctrl && !combo.modifiers.ctrl && Self::is_vk_physically_down(VK_CONTROL) {
                    inputs.push(make_event(VK_CONTROL, true));
                }
                if held.alt && !combo.modifiers.alt && Self::is_vk_physically_down(VK_MENU) {
                    inputs.push(make_event(VK_MENU, true));
                }
                if held.shift && !combo.modifiers.shift && Self::is_vk_physically_down(VK_SHIFT) {
                    inputs.push(make_event(VK_SHIFT, true));
                }
                if held.meta && !combo.modifiers.meta && Self::is_vk_physically_down(VK_LWIN) {
                    inputs.push(make_event(VK_LWIN, true));
                }
            }
        }

        if combo.modifiers.ctrl {
            inputs.push(make_event(VK_CONTROL, false));
        }
        if combo.modifiers.alt {
            inputs.push(make_event(VK_MENU, false));
        }
        if combo.modifiers.shift {
            inputs.push(make_event(VK_SHIFT, false));
        }
        if combo.modifiers.meta {
            inputs.push(make_event(VK_LWIN, false));
        }

        let vk = to_win32_vk(combo.key);
        inputs.push(make_event(vk, false));
        inputs.push(make_event(vk, true));

        if combo.modifiers.meta {
            inputs.push(make_event(VK_LWIN, true));
        }
        if combo.modifiers.shift {
            inputs.push(make_event(VK_SHIFT, true));
        }
        if combo.modifiers.alt {
            inputs.push(make_event(VK_MENU, true));
        }
        if combo.modifiers.ctrl {
            inputs.push(make_event(VK_CONTROL, true));
        }

        let sent = unsafe {
            SendInput(
                inputs.len() as u32,
                inputs.as_ptr(),
                size_of::<Input>() as i32,
            )
        };
        if sent == 0 {
            let err = unsafe { GetLastError() };
            anyhow::bail!("Win32 SendInput failed (error {})", err);
        }

        log::info!(
            "SendInput dispatched '{}' ({}/{} event(s), vk={:#x})",
            combo,
            sent,
            inputs.len(),
            vk
        );
        Ok(())
    }

    #[cfg(target_os = "windows")]
    fn send_unicode_text(text: &str) -> Result<()> {
        let mut inputs = Vec::with_capacity(text.len() * 2);
        for unit in text.encode_utf16() {
            if unit == b'\r' as u16 {
                continue;
            }
            if unit == b'\n' as u16 {
                let scan = unsafe { MapVirtualKeyW(VK_RETURN as u32, 0) } as u16;
                inputs.push(Self::build_key_event(VK_RETURN, scan, false));
                inputs.push(Self::build_key_event(VK_RETURN, scan, true));
            } else {
                inputs.push(Input {
                    r#type: INPUT_KEYBOARD,
                    u: InputUnion {
                        ki: KeybdInput {
                            w_vk: 0,
                            w_scan: unit,
                            dw_flags: KEYEVENTF_UNICODE,
                            time: 0,
                            dw_extra_info: 0,
                        },
                    },
                });
                inputs.push(Input {
                    r#type: INPUT_KEYBOARD,
                    u: InputUnion {
                        ki: KeybdInput {
                            w_vk: 0,
                            w_scan: unit,
                            dw_flags: KEYEVENTF_UNICODE | KEYEVENTF_KEYUP,
                            time: 0,
                            dw_extra_info: 0,
                        },
                    },
                });
            }
        }
        if inputs.is_empty() {
            return Ok(());
        }
        let sent = unsafe {
            SendInput(
                inputs.len() as u32,
                inputs.as_ptr(),
                size_of::<Input>() as i32,
            )
        };
        if sent == 0 {
            anyhow::bail!("SendInput(UNICODE) failed (error {})", unsafe {
                GetLastError()
            });
        }
        log::info!("Typed {} UTF-16 event(s)", sent);
        Ok(())
    }

    #[cfg(target_os = "windows")]
    fn shell_execute(file: &str, params: Option<&str>) -> Result<()> {
        let op: Vec<u16> = "open".encode_utf16().chain(std::iter::once(0)).collect();
        let file_w: Vec<u16> = file.encode_utf16().chain(std::iter::once(0)).collect();
        let params_w: Option<Vec<u16>> =
            params.map(|p| p.encode_utf16().chain(std::iter::once(0)).collect());
        let res = unsafe {
            ShellExecuteW(
                null_mut(),
                op.as_ptr(),
                file_w.as_ptr(),
                params_w.as_ref().map_or(null(), |v| v.as_ptr()),
                null(),
                SW_SHOWNORMAL,
            )
        };
        if res <= 32 {
            anyhow::bail!("ShellExecuteW failed for '{}' (code {})", file, res);
        }
        Ok(())
    }

    #[cfg(target_os = "windows")]
    fn toggle_mic_mute_win32() -> Result<String> {
        const CLSID_MM_DEVICE_ENUMERATOR: Guid = Guid {
            data1: 0xBCDE_0395,
            data2: 0xE52F,
            data3: 0x467C,
            data4: [0x8E, 0x3D, 0xC4, 0x57, 0x92, 0x91, 0x69, 0x2E],
        };
        const IID_IMM_DEVICE_ENUMERATOR: Guid = Guid {
            data1: 0xA956_64D2,
            data2: 0x9614,
            data3: 0x4F35,
            data4: [0xA7, 0x46, 0xDE, 0x8D, 0xB6, 0x36, 0x17, 0xE6],
        };
        const IID_IAUDIO_ENDPOINT_VOLUME: Guid = Guid {
            data1: 0x5CDF_2C82,
            data2: 0x841E,
            data3: 0x4546,
            data4: [0x97, 0x22, 0x0C, 0xF7, 0x40, 0x78, 0x22, 0x9A],
        };
        const CLSCTX_ALL: u32 = 23;
        const COINIT_APARTMENTTHREADED: u32 = 0x2;
        const RPC_E_CHANGED_MODE: i32 = -2147417850; // 0x80010106
        const E_CAPTURE: u32 = 1;
        const E_COMMUNICATIONS: u32 = 2;
        const E_CONSOLE: u32 = 0;

        unsafe {
            let init_hr = CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED);
            let should_uninit = init_hr >= 0;
            if init_hr < 0 && init_hr != RPC_E_CHANGED_MODE {
                anyhow::bail!("CoInitializeEx failed (HRESULT {:#x})", init_hr);
            }

            let release_com = |ptr: *mut c_void| {
                if !ptr.is_null() {
                    let vtbl = *(ptr as *const *const *const c_void);
                    let release: extern "system" fn(*mut c_void) -> u32 =
                        std::mem::transmute(*vtbl.add(2));
                    release(ptr);
                }
            };

            let mut enumerator: *mut c_void = null_mut();
            let hr = CoCreateInstance(
                &CLSID_MM_DEVICE_ENUMERATOR,
                null_mut(),
                CLSCTX_ALL,
                &IID_IMM_DEVICE_ENUMERATOR,
                &mut enumerator,
            );
            if hr < 0 || enumerator.is_null() {
                if should_uninit {
                    CoUninitialize();
                }
                anyhow::bail!("CoCreateInstance(MMDeviceEnumerator) failed ({:#x})", hr);
            }

            let enum_vtbl = *(enumerator as *const *const *const c_void);
            let get_default: extern "system" fn(*mut c_void, u32, u32, *mut *mut c_void) -> i32 =
                std::mem::transmute(*enum_vtbl.add(4));

            let mut device: *mut c_void = null_mut();
            let mut dev_hr = get_default(enumerator, E_CAPTURE, E_COMMUNICATIONS, &mut device);
            if dev_hr < 0 || device.is_null() {
                dev_hr = get_default(enumerator, E_CAPTURE, E_CONSOLE, &mut device);
            }
            if dev_hr < 0 || device.is_null() {
                release_com(enumerator);
                if should_uninit {
                    CoUninitialize();
                }
                anyhow::bail!("No default capture microphone found ({:#x})", dev_hr);
            }

            let dev_vtbl = *(device as *const *const *const c_void);
            let activate: extern "system" fn(
                *mut c_void,
                *const Guid,
                u32,
                *mut c_void,
                *mut *mut c_void,
            ) -> i32 = std::mem::transmute(*dev_vtbl.add(3));

            let mut vol: *mut c_void = null_mut();
            let act_hr = activate(
                device,
                &IID_IAUDIO_ENDPOINT_VOLUME,
                CLSCTX_ALL,
                null_mut(),
                &mut vol,
            );
            if act_hr < 0 || vol.is_null() {
                release_com(device);
                release_com(enumerator);
                if should_uninit {
                    CoUninitialize();
                }
                anyhow::bail!(
                    "IMMDevice::Activate(IAudioEndpointVolume) failed ({:#x})",
                    act_hr
                );
            }

            let vol_vtbl = *(vol as *const *const *const c_void);
            let set_mute: extern "system" fn(*mut c_void, i32, *const Guid) -> i32 =
                std::mem::transmute(*vol_vtbl.add(14));
            let get_mute: extern "system" fn(*mut c_void, *mut i32) -> i32 =
                std::mem::transmute(*vol_vtbl.add(15));

            let mut muted: i32 = 0;
            let gm_hr = get_mute(vol, &mut muted);
            let next_muted = if muted != 0 { 0 } else { 1 };
            let sm_hr = set_mute(vol, next_muted, null());

            release_com(vol);
            release_com(device);
            release_com(enumerator);
            if should_uninit {
                CoUninitialize();
            }

            if gm_hr < 0 || sm_hr < 0 {
                anyhow::bail!(
                    "IAudioEndpointVolume mute toggle failed ({:#x} / {:#x})",
                    gm_hr,
                    sm_hr
                );
            }

            let status = if next_muted != 0 {
                "Mic Muted"
            } else {
                "Mic Unmuted"
            };
            log::info!("System microphone state -> {}", status);
            Ok(status.to_string())
        }
    }

    #[cfg(target_os = "windows")]
    fn execute_action_win32(
        action: &Action,
        held_trigger_mods: Option<Modifiers>,
    ) -> Result<Option<String>> {
        match action {
            Action::KeyCombo { combo } => {
                Self::send_combo_win32(combo, held_trigger_mods)?;
                Ok(None)
            }
            Action::TypeText { text } => {
                Self::send_unicode_text(text)?;
                Ok(Some("Typed snippet".to_string()))
            }
            Action::LaunchApp { command, args } => {
                use std::os::windows::process::CommandExt;
                const CREATE_NO_WINDOW: u32 = 0x0800_0000;
                let res = std::process::Command::new(command)
                    .args(args)
                    .creation_flags(CREATE_NO_WINDOW)
                    .spawn();
                if res.is_err() {
                    let joined = if args.is_empty() {
                        None
                    } else {
                        Some(args.join(" "))
                    };
                    Self::shell_execute(command, joined.as_deref())?;
                }
                log::info!("Launched app: {} {:?}", command, args);
                Ok(Some(format!("Launched {}", command)))
            }
            Action::OpenUrl { url } => {
                Self::shell_execute(url, None)?;
                log::info!("Opened URL: {}", url);
                Ok(Some("Opened URL".to_string()))
            }
            Action::Macro { steps } => {
                for step in steps {
                    match step {
                        MacroStep::KeyCombo { combo } => {
                            Self::send_combo_win32(combo, None)?;
                        }
                        MacroStep::TypeText { text } => {
                            Self::send_unicode_text(text)?;
                        }
                        MacroStep::DelayMs { ms } => {
                            thread::sleep(std::time::Duration::from_millis(
                                (*ms).min(10_000) as u64
                            ));
                        }
                    }
                }
                log::info!("Executed macro ({} step(s))", steps.len());
                Ok(Some(format!("Macro ({} steps)", steps.len())))
            }
            Action::System { command } => match command {
                SystemCommand::MicMute => {
                    let status = Self::toggle_mic_mute_win32()?;
                    Ok(Some(status))
                }
                SystemCommand::LockScreen => {
                    let ok = unsafe { LockWorkStation() };
                    if ok == 0 {
                        anyhow::bail!("LockWorkStation failed (error {})", unsafe {
                            GetLastError()
                        });
                    }
                    Ok(Some("Screen Locked".to_string()))
                }
                SystemCommand::DisplayOff => {
                    unsafe {
                        SendMessageW(HWND_BROADCAST, WM_SYSCOMMAND, SC_MONITORPOWER, 2);
                    }
                    Ok(Some("Display Off".to_string()))
                }
            },
        }
    }

    #[allow(dead_code)]
    fn win32_modifiers(mods: Modifiers) -> u32 {
        let mut flags = MOD_NOREPEAT;
        if mods.ctrl {
            flags |= MOD_CONTROL;
        }
        if mods.alt {
            flags |= MOD_ALT;
        }
        if mods.shift {
            flags |= MOD_SHIFT;
        }
        if mods.meta {
            flags |= MOD_WIN;
        }
        flags
    }
}

impl Drop for WindowsBackend {
    fn drop(&mut self) {
        let _ = self.cmd_tx.send(WorkerCommand::Shutdown);
        self.wake_worker();
        if let Some(handle) = self.worker_handle.take() {
            let _ = handle.join();
        }
    }
}

impl PlatformBackend for WindowsBackend {
    fn apply_config(&mut self, config: &AppConfig, effective_enabled: bool) -> Result<Vec<String>> {
        let (reply_tx, reply_rx) = mpsc::channel();
        self.cmd_tx
            .send(WorkerCommand::ApplyConfig {
                config: config.clone(),
                effective_enabled,
                reply_tx,
            })
            .map_err(|_| anyhow::anyhow!("Win32 hotkey worker thread exited unexpectedly"))?;
        self.wake_worker();

        let (warnings, active_count, profile_name) = reply_rx
            .recv()
            .map_err(|_| anyhow::anyhow!("Failed to receive apply_config reply from worker"))?;
        self.active_count = active_count;
        if let Ok(mut g) = self.active_profile.lock() {
            *g = profile_name;
        }
        Ok(warnings)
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
        held_trigger_mods: Option<Modifiers>,
    ) -> Result<Option<String>> {
        let (reply_tx, reply_rx) = mpsc::channel();
        self.cmd_tx
            .send(WorkerCommand::ExecuteAction {
                action: action.clone(),
                held_trigger_mods,
                reply_tx,
            })
            .map_err(|_| anyhow::anyhow!("Win32 hotkey worker thread exited unexpectedly"))?;
        self.wake_worker();
        reply_rx
            .recv()
            .map_err(|_| anyhow::anyhow!("Failed to receive execute_action reply from worker"))?
    }

    fn active_profile_name(&self) -> String {
        self.active_profile
            .lock()
            .map(|g| g.clone())
            .unwrap_or_else(|_| String::from("Global"))
    }

    fn status_summary(&self) -> String {
        let profile = self.active_profile_name();
        format!(
            "Windows Win32 (tid={}, profile='{}', {} active shortcut(s))",
            self.worker_thread_id, profile, self.active_count
        )
    }

    fn set_wake_sender(&mut self, tx: Sender<()>) {
        if let Ok(mut guard) = self.wake_tx.lock() {
            *guard = Some(tx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_extended_vk_flags() {
        assert!(WindowsBackend::is_extended_vk(to_win32_vk(
            LogicalKey::MediaPlayPause
        )));
        assert!(WindowsBackend::is_extended_vk(to_win32_vk(
            LogicalKey::VolumeUp
        )));
        assert!(WindowsBackend::is_extended_vk(to_win32_vk(
            LogicalKey::ArrowRight
        )));
        assert!(!WindowsBackend::is_extended_vk(to_win32_vk(LogicalKey::A)));
        assert!(!WindowsBackend::is_extended_vk(to_win32_vk(LogicalKey::F2)));
    }
}
