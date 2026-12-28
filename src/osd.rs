#![allow(dead_code)]

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
#[cfg(target_os = "windows")]
use std::sync::Mutex;
#[cfg(target_os = "windows")]
use std::thread::{self, JoinHandle};

#[derive(Clone)]
pub struct OsdController {
    enabled: Arc<AtomicBool>,
    #[cfg(target_os = "windows")]
    hwnd: Arc<Mutex<usize>>,
    #[cfg(target_os = "windows")]
    _worker: Arc<Mutex<Option<JoinHandle<()>>>>,
}

impl OsdController {
    pub fn new(enabled: bool) -> Self {
        let enabled_flag = Arc::new(AtomicBool::new(enabled));
        #[cfg(target_os = "windows")]
        {
            let hwnd = Arc::new(Mutex::new(0usize));
            let hwnd_ref = Arc::clone(&hwnd);
            let worker = thread::Builder::new()
                .name("win32-osd".to_string())
                .spawn(move || {
                    win32_osd::run_osd_loop(hwnd_ref);
                })
                .ok();
            Self {
                enabled: enabled_flag,
                hwnd,
                _worker: Arc::new(Mutex::new(worker)),
            }
        }
        #[cfg(not(target_os = "windows"))]
        {
            Self {
                enabled: enabled_flag,
            }
        }
    }

    pub fn set_enabled(&self, enabled: bool) {
        self.enabled.store(enabled, Ordering::Relaxed);
    }

    pub fn show(&self, title: &str, subtitle: &str) {
        if !self.enabled.load(Ordering::Relaxed) {
            return;
        }
        log::debug!("OSD: {} — {}", title, subtitle);
        #[cfg(target_os = "windows")]
        if let Ok(guard) = self.hwnd.lock() {
            if *guard != 0 {
                win32_osd::trigger_osd(*guard, title, subtitle);
            }
        }
    }

    pub fn shutdown(&self) {
        #[cfg(target_os = "windows")]
        {
            if let Ok(guard) = self.hwnd.lock() {
                if *guard != 0 {
                    win32_osd::post_quit(*guard);
                }
            }
            if let Ok(mut guard) = self._worker.lock() {
                if let Some(handle) = guard.take() {
                    let _ = handle.join();
                }
            }
        }
    }
}

#[cfg(any(target_os = "windows", test))]
#[allow(dead_code, unused_imports)]
mod win32_osd {
    use std::ffi::c_void;
    use std::mem::{size_of, zeroed};
    use std::ptr::{null, null_mut};
    use std::sync::{Arc, Mutex, OnceLock};

    const WS_POPUP: u32 = 0x8000_0000;
    const WS_EX_TOPMOST: u32 = 0x0000_0008;
    const WS_EX_TRANSPARENT: u32 = 0x0000_0020;
    const WS_EX_TOOLWINDOW: u32 = 0x0000_0080;
    const WS_EX_LAYERED: u32 = 0x0008_0000;
    const WS_EX_NOACTIVATE: u32 = 0x0800_0000;

    const LWA_ALPHA: u32 = 0x0000_0002;
    const SW_HIDE: i32 = 0;
    const SW_SHOWNOACTIVATE: i32 = 4;

    const SM_CXSCREEN: i32 = 0;
    const SM_CYSCREEN: i32 = 1;

    const WM_DESTROY: u32 = 0x0002;
    const WM_PAINT: u32 = 0x000F;
    const WM_TIMER: u32 = 0x0113;
    const WM_APP_OSD_SHOW: u32 = 0x8010;
    const WM_APP_OSD_QUIT: u32 = 0x8011;

    const TIMER_HOLD_ID: usize = 1;
    const TIMER_FADE_ID: usize = 2;
    const HOLD_DURATION_MS: u32 = 1200;
    const FADE_INTERVAL_MS: u32 = 25;
    const INITIAL_ALPHA: u8 = 235;
    const FADE_STEP: u8 = 22;

    const OSD_WIDTH: i32 = 320;
    const OSD_HEIGHT: i32 = 58;

    const TRANSPARENT_BK: i32 = 1;
    const PS_SOLID: i32 = 0;
    const FW_SEMIBOLD: i32 = 600;
    const FW_NORMAL: i32 = 400;
    const DEFAULT_CHARSET: u32 = 1;
    const CLEARTYPE_QUALITY: u32 = 5;
    const DT_CENTER: u32 = 0x0001;
    const DT_SINGLELINE: u32 = 0x0020;
    const DT_END_ELLIPSIS: u32 = 0x8000;

    #[derive(Default)]
    struct OsdContent {
        title: String,
        subtitle: String,
        alpha: u8,
    }

    static OSD_CONTENT: OnceLock<Mutex<OsdContent>> = OnceLock::new();

    fn content() -> &'static Mutex<OsdContent> {
        OSD_CONTENT.get_or_init(|| Mutex::new(OsdContent::default()))
    }

    #[repr(C)]
    #[derive(Copy, Clone)]
    struct Point {
        x: i32,
        y: i32,
    }

    #[repr(C)]
    #[derive(Copy, Clone)]
    struct Rect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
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
    struct PaintStruct {
        hdc: *mut c_void,
        f_erase: i32,
        rc_paint: Rect,
        f_restore: i32,
        f_inc_update: i32,
        rgb_reserved: [u8; 32],
    }

    type WndProc =
        extern "system" fn(hwnd: *mut c_void, msg: u32, w_param: usize, l_param: isize) -> isize;

    #[repr(C)]
    struct WndClassExW {
        cb_size: u32,
        style: u32,
        lpfn_wnd_proc: WndProc,
        cb_cls_extra: i32,
        cb_wnd_extra: i32,
        h_instance: *mut c_void,
        h_icon: *mut c_void,
        h_cursor: *mut c_void,
        hbr_background: *mut c_void,
        lpsz_menu_name: *const u16,
        lpsz_class_name: *const u16,
        h_icon_sm: *mut c_void,
    }

    #[cfg(target_os = "windows")]
    #[link(name = "kernel32")]
    extern "system" {
        fn GetModuleHandleW(lp_module_name: *const u16) -> *mut c_void;
    }

    #[cfg(target_os = "windows")]
    #[link(name = "user32")]
    extern "system" {
        fn RegisterClassExW(lpwcx: *const WndClassExW) -> u16;
        fn CreateWindowExW(
            dw_ex_style: u32,
            lp_class_name: *const u16,
            lp_window_name: *const u16,
            dw_style: u32,
            x: i32,
            y: i32,
            n_width: i32,
            n_height: i32,
            h_wnd_parent: *mut c_void,
            h_menu: *mut c_void,
            h_instance: *mut c_void,
            lp_param: *mut c_void,
        ) -> *mut c_void;
        fn DestroyWindow(h_wnd: *mut c_void) -> i32;
        fn DefWindowProcW(h_wnd: *mut c_void, msg: u32, w_param: usize, l_param: isize) -> isize;
        fn GetMessageW(
            lp_msg: *mut Msg,
            hwnd: *mut c_void,
            w_msg_filter_min: u32,
            w_msg_filter_max: u32,
        ) -> i32;
        fn TranslateMessage(lp_msg: *const Msg) -> i32;
        fn DispatchMessageW(lp_msg: *const Msg) -> isize;
        fn PostMessageW(h_wnd: *mut c_void, msg: u32, w_param: usize, l_param: isize) -> i32;
        fn PostQuitMessage(n_exit_code: i32);
        fn GetSystemMetrics(n_index: i32) -> i32;
        fn ShowWindow(h_wnd: *mut c_void, n_cmd_show: i32) -> i32;
        fn SetWindowPos(
            h_wnd: *mut c_void,
            h_wnd_insert_after: *mut c_void,
            x: i32,
            y: i32,
            cx: i32,
            cy: i32,
            u_flags: u32,
        ) -> i32;
        fn SetLayeredWindowAttributes(
            hwnd: *mut c_void,
            cr_key: u32,
            b_alpha: u8,
            dw_flags: u32,
        ) -> i32;
        fn SetTimer(
            h_wnd: *mut c_void,
            n_id_event: usize,
            u_elapse: u32,
            lp_timer_func: *const c_void,
        ) -> usize;
        fn KillTimer(h_wnd: *mut c_void, u_id_event: usize) -> i32;
        fn InvalidateRect(h_wnd: *mut c_void, lp_rect: *const Rect, b_erase: i32) -> i32;
        fn BeginPaint(hwnd: *mut c_void, lp_paint: *mut PaintStruct) -> *mut c_void;
        fn EndPaint(hwnd: *mut c_void, lp_paint: *const PaintStruct) -> i32;
        fn DrawTextW(
            hdc: *mut c_void,
            lpch_text: *const u16,
            cch_text: i32,
            lprc: *mut Rect,
            format: u32,
        ) -> i32;
    }

    #[cfg(target_os = "windows")]
    #[link(name = "gdi32")]
    extern "system" {
        fn CreateSolidBrush(color: u32) -> *mut c_void;
        fn CreatePen(i_style: i32, c_width: i32, color: u32) -> *mut c_void;
        fn SelectObject(hdc: *mut c_void, h: *mut c_void) -> *mut c_void;
        fn DeleteObject(ho: *mut c_void) -> i32;
        fn RoundRect(
            hdc: *mut c_void,
            left: i32,
            top: i32,
            right: i32,
            bottom: i32,
            width: i32,
            height: i32,
        ) -> i32;
        fn SetBkMode(hdc: *mut c_void, mode: i32) -> i32;
        fn SetTextColor(hdc: *mut c_void, color: u32) -> u32;
        fn CreateFontW(
            c_height: i32,
            c_width: i32,
            c_escapement: i32,
            c_orientation: i32,
            c_weight: i32,
            b_italic: u32,
            b_underline: u32,
            b_strike_out: u32,
            i_char_set: u32,
            i_out_precision: u32,
            i_clip_precision: u32,
            i_quality: u32,
            i_pitch_and_family: u32,
            psz_face_name: *const u16,
        ) -> *mut c_void;
    }

    const fn rgb_win32(r: u8, g: u8, b: u8) -> u32 {
        (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
    }

    fn wide_null(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    #[cfg(target_os = "windows")]
    fn paint_osd(hwnd: *mut c_void) {
        let (title, subtitle) = content()
            .lock()
            .map(|c| (c.title.clone(), c.subtitle.clone()))
            .unwrap_or_default();

        unsafe {
            let mut ps: PaintStruct = zeroed();
            let hdc = BeginPaint(hwnd, &mut ps);
            if hdc.is_null() {
                return;
            }

            let brush = CreateSolidBrush(rgb_win32(22, 26, 35));
            let pen = CreatePen(PS_SOLID, 2, rgb_win32(79, 156, 249));
            let old_brush = SelectObject(hdc, brush);
            let old_pen = SelectObject(hdc, pen);

            RoundRect(hdc, 1, 1, OSD_WIDTH - 1, OSD_HEIGHT - 1, 14, 14);
            SetBkMode(hdc, TRANSPARENT_BK);

            let face = wide_null("Segoe UI");
            let title_font = CreateFontW(
                -15,
                0,
                0,
                0,
                FW_SEMIBOLD,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                0,
                0,
                CLEARTYPE_QUALITY,
                0,
                face.as_ptr(),
            );
            let sub_font = CreateFontW(
                -12,
                0,
                0,
                0,
                FW_NORMAL,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                0,
                0,
                CLEARTYPE_QUALITY,
                0,
                face.as_ptr(),
            );

            let old_font = SelectObject(hdc, title_font);
            SetTextColor(hdc, rgb_win32(240, 244, 252));
            let title_w: Vec<u16> = title.encode_utf16().collect();
            let mut title_rc = if subtitle.is_empty() {
                Rect {
                    left: 14,
                    top: 18,
                    right: OSD_WIDTH - 14,
                    bottom: OSD_HEIGHT - 10,
                }
            } else {
                Rect {
                    left: 14,
                    top: 10,
                    right: OSD_WIDTH - 14,
                    bottom: 32,
                }
            };
            DrawTextW(
                hdc,
                title_w.as_ptr(),
                title_w.len() as i32,
                &mut title_rc,
                DT_CENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
            );

            if !subtitle.is_empty() {
                SelectObject(hdc, sub_font);
                SetTextColor(hdc, rgb_win32(142, 168, 210));
                let sub_w: Vec<u16> = subtitle.encode_utf16().collect();
                let mut sub_rc = Rect {
                    left: 14,
                    top: 32,
                    right: OSD_WIDTH - 14,
                    bottom: OSD_HEIGHT - 6,
                };
                DrawTextW(
                    hdc,
                    sub_w.as_ptr(),
                    sub_w.len() as i32,
                    &mut sub_rc,
                    DT_CENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
                );
            }

            SelectObject(hdc, old_font);
            SelectObject(hdc, old_brush);
            SelectObject(hdc, old_pen);
            DeleteObject(title_font);
            DeleteObject(sub_font);
            DeleteObject(brush);
            DeleteObject(pen);

            EndPaint(hwnd, &ps);
        }
    }

    #[cfg(target_os = "windows")]
    extern "system" fn osd_wnd_proc(
        hwnd: *mut c_void,
        msg: u32,
        w_param: usize,
        l_param: isize,
    ) -> isize {
        match msg {
            WM_APP_OSD_SHOW => {
                unsafe {
                    KillTimer(hwnd, TIMER_HOLD_ID);
                    KillTimer(hwnd, TIMER_FADE_ID);
                    if let Ok(mut c) = content().lock() {
                        c.alpha = INITIAL_ALPHA;
                    }
                    let screen_w = GetSystemMetrics(SM_CXSCREEN);
                    let screen_h = GetSystemMetrics(SM_CYSCREEN);
                    let x = (screen_w - OSD_WIDTH) / 2;
                    let y = screen_h - OSD_HEIGHT - 90;
                    SetWindowPos(
                        hwnd,
                        (-1isize) as *mut c_void,
                        x,
                        y,
                        OSD_WIDTH,
                        OSD_HEIGHT,
                        0x0010,
                    );
                    SetLayeredWindowAttributes(hwnd, 0, INITIAL_ALPHA, LWA_ALPHA);
                    InvalidateRect(hwnd, null(), 1);
                    ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                    SetTimer(hwnd, TIMER_HOLD_ID, HOLD_DURATION_MS, null());
                }
                0
            }
            WM_TIMER => {
                if w_param == TIMER_HOLD_ID {
                    unsafe {
                        KillTimer(hwnd, TIMER_HOLD_ID);
                        SetTimer(hwnd, TIMER_FADE_ID, FADE_INTERVAL_MS, null());
                    }
                } else if w_param == TIMER_FADE_ID {
                    let next_alpha = content()
                        .lock()
                        .map(|mut c| {
                            c.alpha = c.alpha.saturating_sub(FADE_STEP);
                            c.alpha
                        })
                        .unwrap_or(0);
                    unsafe {
                        if next_alpha == 0 {
                            KillTimer(hwnd, TIMER_FADE_ID);
                            ShowWindow(hwnd, SW_HIDE);
                        } else {
                            SetLayeredWindowAttributes(hwnd, 0, next_alpha, LWA_ALPHA);
                        }
                    }
                }
                0
            }
            WM_PAINT => {
                paint_osd(hwnd);
                0
            }
            WM_APP_OSD_QUIT => {
                unsafe {
                    DestroyWindow(hwnd);
                }
                0
            }
            WM_DESTROY => {
                unsafe {
                    PostQuitMessage(0);
                }
                0
            }
            _ => unsafe { DefWindowProcW(hwnd, msg, w_param, l_param) },
        }
    }

    #[cfg(target_os = "windows")]
    pub fn trigger_osd(hwnd_val: usize, title: &str, subtitle: &str) {
        if let Ok(mut c) = content().lock() {
            c.title = title.to_string();
            c.subtitle = subtitle.to_string();
        }
        unsafe {
            PostMessageW(hwnd_val as *mut c_void, WM_APP_OSD_SHOW, 0, 0);
        }
    }

    #[cfg(target_os = "windows")]
    pub fn post_quit(hwnd_val: usize) {
        unsafe {
            PostMessageW(hwnd_val as *mut c_void, WM_APP_OSD_QUIT, 0, 0);
        }
    }

    #[cfg(target_os = "windows")]
    pub fn run_osd_loop(hwnd_out: Arc<Mutex<usize>>) {
        unsafe {
            let h_instance = GetModuleHandleW(null());
            let class_name = wide_null("HotkeysOsdWindowClass");
            let window_name = wide_null("HotkeysOsd");

            let wc = WndClassExW {
                cb_size: size_of::<WndClassExW>() as u32,
                style: 0,
                lpfn_wnd_proc: osd_wnd_proc,
                cb_cls_extra: 0,
                cb_wnd_extra: 0,
                h_instance,
                h_icon: null_mut(),
                h_cursor: null_mut(),
                hbr_background: null_mut(),
                lpsz_menu_name: null(),
                lpsz_class_name: class_name.as_ptr(),
                h_icon_sm: null_mut(),
            };
            RegisterClassExW(&wc);

            let ex_style = WS_EX_TOPMOST
                | WS_EX_TRANSPARENT
                | WS_EX_TOOLWINDOW
                | WS_EX_LAYERED
                | WS_EX_NOACTIVATE;
            let hwnd = CreateWindowExW(
                ex_style,
                class_name.as_ptr(),
                window_name.as_ptr(),
                WS_POPUP,
                0,
                0,
                OSD_WIDTH,
                OSD_HEIGHT,
                null_mut(),
                null_mut(),
                h_instance,
                null_mut(),
            );
            if hwnd.is_null() {
                log::warn!("Failed to create Win32 OSD overlay window");
                return;
            }

            if let Ok(mut guard) = hwnd_out.lock() {
                *guard = hwnd as usize;
            }

            let mut msg: Msg = zeroed();
            while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }

            if let Ok(mut guard) = hwnd_out.lock() {
                *guard = 0;
            }
        }
    }
}
