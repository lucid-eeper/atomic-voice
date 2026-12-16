//! Native Windows system tray icon (`Shell_NotifyIconW`) so clicking X hides
//! Atomic Voice to the tray while audio processing continues in the background.

use crate::params::Params;
use crossbeam_channel::{unbounded, Receiver, Sender};
use eframe::egui;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayCmd {
    Show,
    ToggleMute,
    ToggleMonitor,
    CheckUpdates,
    Quit,
}

pub struct SystemTray {
    cmd_rx: Receiver<TrayCmd>,
    tray_hwnd: Arc<AtomicIsize>,
    thread: Option<JoinHandle<()>>,
}

impl SystemTray {
    pub fn start(ctx: egui::Context, params: Arc<Params>, quitting: Arc<AtomicBool>) -> Self {
        let (cmd_tx, cmd_rx) = unbounded();
        let tray_hwnd = Arc::new(AtomicIsize::new(0));
        let hwnd_slot = tray_hwnd.clone();
        let thread = thread::Builder::new()
            .name("voice-tray".into())
            .spawn(move || run_tray(ctx, params, quitting, cmd_tx, hwnd_slot))
            .ok();
        SystemTray {
            cmd_rx,
            tray_hwnd,
            thread,
        }
    }

    pub fn poll(&self) -> Vec<TrayCmd> {
        let mut out = Vec::new();
        while let Ok(c) = self.cmd_rx.try_recv() {
            out.push(c);
        }
        out
    }
}

impl Drop for SystemTray {
    fn drop(&mut self) {
        let hwnd = self.tray_hwnd.load(Ordering::Relaxed);
        if hwnd != 0 {
            unsafe {
                PostMessageW(hwnd, WM_CLOSE, 0, 0);
            }
        }
        let _ = self.thread.take();
    }
}

const WM_DESTROY: u32 = 0x0002;
const WM_CLOSE: u32 = 0x0010;
const WM_APP: u32 = 0x8000;
const WM_TRAY: u32 = WM_APP + 1;
const WM_SHOW_EXISTING: u32 = WM_APP + 2;
const ERROR_ALREADY_EXISTS: u32 = 183;
const WM_LBUTTONUP: u32 = 0x0202;
const WM_LBUTTONDBLCLK: u32 = 0x0203;
const WM_RBUTTONUP: u32 = 0x0205;
const WM_CONTEXTMENU: u32 = 0x007B;

const NIM_ADD: u32 = 0x0000_0000;
const NIM_DELETE: u32 = 0x0000_0002;
const NIF_MESSAGE: u32 = 0x0000_0001;
const NIF_ICON: u32 = 0x0000_0002;
const NIF_TIP: u32 = 0x0000_0004;

const MF_STRING: u32 = 0x0000_0000;
const MF_SEPARATOR: u32 = 0x0000_0800;
const MF_CHECKED: u32 = 0x0000_0008;
const TPM_RETURNCMD: u32 = 0x0100;
const TPM_RIGHTBUTTON: u32 = 0x0002;

const SW_RESTORE: i32 = 9;
const SW_SHOW: i32 = 5;
const DIB_RGB_COLORS: u32 = 0;
const BI_RGB: u32 = 0;
const IDI_APPLICATION: usize = 32512;

const ID_OPEN: usize = 1001;
const ID_MUTE: usize = 1002;
const ID_HEAR: usize = 1003;
const ID_QUIT: usize = 1004;
const ID_UPDATE: usize = 1005;

#[repr(C)]
struct Point {
    x: i32,
    y: i32,
}

#[repr(C)]
struct Msg {
    hwnd: isize,
    message: u32,
    wparam: usize,
    lparam: isize,
    time: u32,
    pt: Point,
    l_private: u32,
}

#[repr(C)]
struct WndClassW {
    style: u32,
    lpfn_wnd_proc: unsafe extern "system" fn(isize, u32, usize, isize) -> isize,
    cb_cls_extra: i32,
    cb_wnd_extra: i32,
    h_instance: isize,
    h_icon: isize,
    h_cursor: isize,
    h_br_background: isize,
    lpsz_menu_name: *const u16,
    lpsz_class_name: *const u16,
}

#[repr(C)]
struct NotifyIconDataW {
    cb_size: u32,
    h_wnd: isize,
    u_id: u32,
    u_flags: u32,
    u_callback_message: u32,
    h_icon: isize,
    sz_tip: [u16; 128],
    dw_state: u32,
    dw_state_mask: u32,
    sz_info: [u16; 256],
    u_version_or_timeout: u32,
    sz_info_title: [u16; 64],
    dw_info_flags: u32,
    guid_item: [u8; 16],
    h_balloon_icon: isize,
}

#[repr(C)]
struct BitmapInfoHeader {
    bi_size: u32,
    bi_width: i32,
    bi_height: i32,
    bi_planes: u16,
    bi_bit_count: u16,
    bi_compression: u32,
    bi_size_image: u32,
    bi_x_pels_per_meter: i32,
    bi_y_pels_per_meter: i32,
    bi_clr_used: u32,
    bi_clr_important: u32,
}

#[repr(C)]
struct IconInfo {
    f_icon: i32,
    x_hotspot: u32,
    y_hotspot: u32,
    hbm_mask: isize,
    hbm_color: isize,
}

#[link(name = "kernel32")]
extern "system" {
    fn GetModuleHandleW(lp_module_name: *const u16) -> isize;
}

#[link(name = "user32")]
extern "system" {
    fn RegisterClassW(lp_wnd_class: *const WndClassW) -> u16;
    fn CreateWindowExW(
        dw_ex_style: u32,
        lp_class_name: *const u16,
        lp_window_name: *const u16,
        dw_style: u32,
        x: i32,
        y: i32,
        n_width: i32,
        n_height: i32,
        h_wnd_parent: isize,
        h_menu: isize,
        h_instance: isize,
        lp_param: *mut c_void,
    ) -> isize;
    fn DestroyWindow(h_wnd: isize) -> i32;
    fn DefWindowProcW(h_wnd: isize, msg: u32, w_param: usize, l_param: isize) -> isize;
    fn GetMessageW(lp_msg: *mut c_void, h_wnd: isize, w_msg_filter_min: u32, w_msg_filter_max: u32) -> i32;
    fn TranslateMessage(lp_msg: *const c_void) -> i32;
    fn DispatchMessageW(lp_msg: *const c_void) -> isize;
    fn PostQuitMessage(n_exit_code: i32);
    fn PostMessageW(h_wnd: isize, msg: u32, w_param: usize, l_param: isize) -> i32;
    fn FindWindowW(lp_class_name: *const u16, lp_window_name: *const u16) -> isize;
    fn ShowWindow(h_wnd: isize, n_cmd_show: i32) -> i32;
    fn IsIconic(h_wnd: isize) -> i32;
    fn SetForegroundWindow(h_wnd: isize) -> i32;
    fn GetCursorPos(lp_point: *mut Point) -> i32;
    fn CreatePopupMenu() -> isize;
    fn AppendMenuW(h_menu: isize, u_flags: u32, u_id_new_item: usize, lp_new_item: *const u16) -> i32;
    fn TrackPopupMenu(h_menu: isize, u_flags: u32, x: i32, y: i32, n_reserved: i32, h_wnd: isize, prc_rect: *const c_void) -> i32;
    fn DestroyMenu(h_menu: isize) -> i32;
    fn LoadIconW(h_instance: isize, lp_icon_name: *const u16) -> isize;
    fn CreateIconIndirect(piconinfo: *const IconInfo) -> isize;
    fn DestroyIcon(h_icon: isize) -> i32;
    fn SetWindowLongPtrW(h_wnd: isize, n_index: i32, dw_new_long: isize) -> isize;
    fn GetWindowLongPtrW(h_wnd: isize, n_index: i32) -> isize;
    fn RegisterWindowMessageW(lp_string: *const u16) -> u32;
}

static TASKBAR_CREATED_MSG: AtomicU32 = AtomicU32::new(0);

#[link(name = "shell32")]
extern "system" {
    fn Shell_NotifyIconW(dw_message: u32, lp_data: *const NotifyIconDataW) -> i32;
}

#[link(name = "gdi32")]
extern "system" {
    fn CreateDIBSection(hdc: isize, pbmi: *const BitmapInfoHeader, usage: u32, ppv_bits: *mut *mut u8, h_section: isize, offset: u32) -> isize;
    fn CreateBitmap(n_width: i32, n_height: i32, n_planes: u32, n_bit_count: u32, lp_bits: *const c_void) -> isize;
    fn DeleteObject(ho: isize) -> i32;
}

#[link(name = "kernel32")]
extern "system" {
    fn CreateMutexW(lp_mutex_attributes: *const c_void, b_initial_owner: i32, lp_name: *const u16) -> isize;
    fn GetLastError() -> u32;
    fn CloseHandle(h_object: isize) -> i32;
}

const GWLP_USERDATA: i32 = -21;

struct TrayState {
    ctx: egui::Context,
    params: Arc<Params>,
    quitting: Arc<AtomicBool>,
    cmd_tx: Sender<TrayCmd>,
    hicon: isize,
}

fn wide_z(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn create_tray_icon() -> isize {
    unsafe {
        let sz = 32usize;
        let rgba = crate::logo::render_rgba(sz as u32);
        let bmi = BitmapInfoHeader {
            bi_size: std::mem::size_of::<BitmapInfoHeader>() as u32,
            bi_width: sz as i32,
            bi_height: -(sz as i32),
            bi_planes: 1,
            bi_bit_count: 32,
            bi_compression: BI_RGB,
            bi_size_image: 0,
            bi_x_pels_per_meter: 0,
            bi_y_pels_per_meter: 0,
            bi_clr_used: 0,
            bi_clr_important: 0,
        };
        let mut bits: *mut u8 = std::ptr::null_mut();
        let hbm_color = CreateDIBSection(0, &bmi, DIB_RGB_COLORS, &mut bits, 0, 0);
        if hbm_color != 0 && !bits.is_null() {
            let px = std::slice::from_raw_parts_mut(bits, sz * sz * 4);
            for i in 0..(sz * sz) {
                let r = rgba[i * 4];
                let g = rgba[i * 4 + 1];
                let b = rgba[i * 4 + 2];
                let a = rgba[i * 4 + 3];
                px[i * 4] = b;
                px[i * 4 + 1] = g;
                px[i * 4 + 2] = r;
                px[i * 4 + 3] = a;
            }
            let mask_bits = vec![0u8; (sz * sz) / 8];
            let hbm_mask = CreateBitmap(sz as i32, sz as i32, 1, 1, mask_bits.as_ptr() as *const c_void);
            let ii = IconInfo {
                f_icon: 1,
                x_hotspot: 0,
                y_hotspot: 0,
                hbm_mask,
                hbm_color,
            };
            let hicon = CreateIconIndirect(&ii);
            if hbm_mask != 0 {
                DeleteObject(hbm_mask);
            }
            DeleteObject(hbm_color);
            if hicon != 0 {
                return hicon;
            }
        }
        LoadIconW(0, IDI_APPLICATION as *const u16)
    }
}

fn restore_main_window(ctx: &egui::Context) {
    unsafe {
        let title = wide_z("Atomic Voice");
        let main_hwnd = FindWindowW(std::ptr::null(), title.as_ptr());
        if main_hwnd != 0 {
            ShowWindow(main_hwnd, SW_SHOW);
            if IsIconic(main_hwnd) != 0 {
                ShowWindow(main_hwnd, SW_RESTORE);
            }
            SetForegroundWindow(main_hwnd);
        }
    }
    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
    ctx.request_repaint();
}

unsafe extern "system" fn wnd_proc(hwnd: isize, msg: u32, wparam: usize, lparam: isize) -> isize {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut TrayState;
    let tb_msg = TASKBAR_CREATED_MSG.load(Ordering::Relaxed);
    if tb_msg != 0 && msg == tb_msg && !ptr.is_null() {
        let st = &*ptr;
        add_tray_icon(hwnd, st.hicon);
        return 0;
    }
    if msg == WM_SHOW_EXISTING && !ptr.is_null() {
        let st = &*ptr;
        restore_main_window(&st.ctx);
        let _ = st.cmd_tx.send(TrayCmd::Show);
        return 0;
    }
    if msg == WM_TRAY && !ptr.is_null() {
        let st = &*ptr;
        let ev = (lparam as u32) & 0xFFFF;
        if ev == WM_LBUTTONUP || ev == WM_LBUTTONDBLCLK {
            restore_main_window(&st.ctx);
            let _ = st.cmd_tx.send(TrayCmd::Show);
            return 0;
        }
        if ev == WM_RBUTTONUP || ev == WM_CONTEXTMENU {
            let hmenu = CreatePopupMenu();
            if hmenu != 0 {
                let open_s = wide_z("Open Atomic Voice");
                let muted = st.params.muted.load(Ordering::Relaxed);
                let mon = st.params.monitor_on.load(Ordering::Relaxed);
                let mute_s = wide_z(if muted { "Unmute Mic" } else { "Mute Mic" });
                let hear_s = wide_z(if mon { "Hear (Monitor): ON" } else { "Hear (Monitor): OFF" });
                let upd_s = wide_z("Check for Updates");
                let quit_s = wide_z("Quit Atomic Voice");

                AppendMenuW(hmenu, MF_STRING, ID_OPEN, open_s.as_ptr());
                AppendMenuW(hmenu, MF_STRING | if muted { MF_CHECKED } else { 0 }, ID_MUTE, mute_s.as_ptr());
                AppendMenuW(hmenu, MF_STRING | if mon { MF_CHECKED } else { 0 }, ID_HEAR, hear_s.as_ptr());
                AppendMenuW(hmenu, MF_SEPARATOR, 0, std::ptr::null());
                AppendMenuW(hmenu, MF_STRING, ID_UPDATE, upd_s.as_ptr());
                AppendMenuW(hmenu, MF_STRING, ID_QUIT, quit_s.as_ptr());

                let mut pt = Point { x: 0, y: 0 };
                GetCursorPos(&mut pt);
                SetForegroundWindow(hwnd);
                let cmd = TrackPopupMenu(
                    hmenu,
                    TPM_RETURNCMD | TPM_RIGHTBUTTON,
                    pt.x,
                    pt.y,
                    0,
                    hwnd,
                    std::ptr::null(),
                ) as usize;
                DestroyMenu(hmenu);

                match cmd {
                    ID_OPEN => {
                        restore_main_window(&st.ctx);
                        let _ = st.cmd_tx.send(TrayCmd::Show);
                    }
                    ID_MUTE => {
                        st.params.muted.store(!muted, Ordering::Relaxed);
                        let _ = st.cmd_tx.send(TrayCmd::ToggleMute);
                        st.ctx.request_repaint();
                    }
                    ID_HEAR => {
                        st.params.monitor_on.store(!mon, Ordering::Relaxed);
                        let _ = st.cmd_tx.send(TrayCmd::ToggleMonitor);
                        st.ctx.request_repaint();
                    }
                    ID_UPDATE => {
                        restore_main_window(&st.ctx);
                        let _ = st.cmd_tx.send(TrayCmd::CheckUpdates);
                    }
                    ID_QUIT => {
                        st.quitting.store(true, Ordering::SeqCst);
                        let mut nid: NotifyIconDataW = std::mem::zeroed();
                        nid.cb_size = std::mem::size_of::<NotifyIconDataW>() as u32;
                        nid.h_wnd = hwnd;
                        nid.u_id = 1;
                        Shell_NotifyIconW(NIM_DELETE, &nid);
                        let _ = st.cmd_tx.send(TrayCmd::Quit);
                        let title = wide_z("Atomic Voice");
                        let main_hwnd = FindWindowW(std::ptr::null(), title.as_ptr());
                        if main_hwnd != 0 {
                            PostMessageW(main_hwnd, WM_CLOSE, 0, 0);
                        }
                        st.ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        st.ctx.request_repaint();
                        PostMessageW(hwnd, WM_CLOSE, 0, 0);
                        std::thread::spawn(|| {
                            std::thread::sleep(std::time::Duration::from_millis(600));
                            std::process::exit(0);
                        });
                    }
                    _ => {}
                }
            }
            return 0;
        }
    } else if msg == WM_CLOSE {
        let mut nid: NotifyIconDataW = std::mem::zeroed();
        nid.cb_size = std::mem::size_of::<NotifyIconDataW>() as u32;
        nid.h_wnd = hwnd;
        nid.u_id = 1;
        Shell_NotifyIconW(NIM_DELETE, &nid);
        DestroyWindow(hwnd);
        return 0;
    } else if msg == WM_DESTROY {
        if !ptr.is_null() {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            let boxed = Box::from_raw(ptr);
            if boxed.hicon != 0 {
                DestroyIcon(boxed.hicon);
            }
        }
        PostQuitMessage(0);
        return 0;
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

fn run_tray(
    ctx: egui::Context,
    params: Arc<Params>,
    quitting: Arc<AtomicBool>,
    cmd_tx: Sender<TrayCmd>,
    hwnd_slot: Arc<AtomicIsize>,
) {
    unsafe {
        let hinst = GetModuleHandleW(std::ptr::null());
        let cls = wide_z("AtomicVoiceTrayWnd");
        let wc = WndClassW {
            style: 0,
            lpfn_wnd_proc: wnd_proc,
            cb_cls_extra: 0,
            cb_wnd_extra: 0,
            h_instance: hinst,
            h_icon: 0,
            h_cursor: 0,
            h_br_background: 0,
            lpsz_menu_name: std::ptr::null(),
            lpsz_class_name: cls.as_ptr(),
        };
        RegisterClassW(&wc);

        let title = wide_z("AtomicVoiceTray");
        let hwnd = CreateWindowExW(
            0,
            cls.as_ptr(),
            title.as_ptr(),
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            hinst,
            std::ptr::null_mut(),
        );
        if hwnd == 0 {
            return;
        }

        let hicon = create_tray_icon();
        let state = Box::new(TrayState {
            ctx,
            params,
            quitting,
            cmd_tx,
            hicon,
        });
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(state) as isize);
        hwnd_slot.store(hwnd, Ordering::Relaxed);

        let tb_name = wide_z("TaskbarCreated");
        TASKBAR_CREATED_MSG.store(RegisterWindowMessageW(tb_name.as_ptr()), Ordering::Relaxed);
        add_tray_icon(hwnd, hicon);

        let mut msg: Msg = std::mem::zeroed();
        while GetMessageW(&mut msg as *mut Msg as *mut c_void, 0, 0, 0) > 0 {
            TranslateMessage(&msg as *const Msg as *const c_void);
            DispatchMessageW(&msg as *const Msg as *const c_void);
        }
        hwnd_slot.store(0, Ordering::Relaxed);
    }
}

unsafe fn add_tray_icon(hwnd: isize, hicon: isize) {
    let mut nid: NotifyIconDataW = std::mem::zeroed();
    nid.cb_size = std::mem::size_of::<NotifyIconDataW>() as u32;
    nid.h_wnd = hwnd;
    nid.u_id = 1;
    nid.u_flags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    nid.u_callback_message = WM_TRAY;
    nid.h_icon = hicon;
    let tip = "Atomic Voice — Click to open";
    for (d, s) in nid.sz_tip.iter_mut().zip(tip.encode_utf16()) {
        *d = s;
    }
    Shell_NotifyIconW(NIM_ADD, &nid);
}

/// Holds the Windows named mutex for the lifetime of the process.
pub struct SingleInstanceGuard(isize);

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe {
                CloseHandle(self.0);
            }
            self.0 = 0;
        }
    }
}

fn acquire_named_mutex(name: &str) -> Option<SingleInstanceGuard> {
    let wname = wide_z(name);
    unsafe {
        let h = CreateMutexW(std::ptr::null(), 1, wname.as_ptr());
        if h == 0 {
            return Some(SingleInstanceGuard(0));
        }
        if GetLastError() == ERROR_ALREADY_EXISTS {
            CloseHandle(h);
            return None;
        }
        Some(SingleInstanceGuard(h))
    }
}

/// Acquire the single-instance lock. If another instance is already running and
/// `notify_existing` is true, bring the existing window to the foreground.
pub fn acquire_single_instance(notify_existing: bool) -> Option<SingleInstanceGuard> {
    let guard = acquire_named_mutex("Local\\AtomicVoiceSingleInstanceMutex");
    if guard.is_none() && notify_existing {
        unsafe {
            let cls = wide_z("AtomicVoiceTrayWnd");
            let title = wide_z("AtomicVoiceTray");
            let tray_hwnd = FindWindowW(cls.as_ptr(), title.as_ptr());
            if tray_hwnd != 0 {
                PostMessageW(tray_hwnd, WM_SHOW_EXISTING, 0, 0);
            } else {
                let win_title = wide_z("Atomic Voice");
                let hwnd = FindWindowW(std::ptr::null(), win_title.as_ptr());
                if hwnd != 0 {
                    ShowWindow(hwnd, SW_RESTORE);
                    SetForegroundWindow(hwnd);
                }
            }
        }
    }
    guard
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_instance_mutex_blocks_duplicate_until_dropped() {
        let name = format!("Local\\AtomicVoiceTestMutex_{}", std::process::id());
        let first = acquire_named_mutex(&name);
        assert!(first.is_some());
        let second = acquire_named_mutex(&name);
        assert!(second.is_none());
        drop(first);
        let third = acquire_named_mutex(&name);
        assert!(third.is_some());
    }
}
