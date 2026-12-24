//! Native Windows system tray icon (`Shell_NotifyIconW`) so clicking X hides
//! Atomic Voice to the tray while audio processing continues in the background.

use crate::params::Params;
use crossbeam_channel::{unbounded, Receiver, Sender};
use eframe::egui;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicIsize, AtomicU32, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayCmd {
    Show,
    /// The mic was muted or opened from outside the window. Says which, because the window
    /// writes its own state every frame and could otherwise undo it.
    Mute(bool),
    ToggleMonitor,
    CheckUpdates,
    Quit,
    /// Quit asked for from outside (`--quit`); ignored while recording.
    QuitIfIdle,
}

pub struct SystemTray {
    cmd_rx: Receiver<TrayCmd>,
    tray_hwnd: Arc<AtomicIsize>,
    thread: Option<JoinHandle<()>>,
    mute_cfg: Arc<MuteKeyConfig>,
}

/// Global mute shortcut and the on-screen MUTED overlay, shared with the tray thread.
/// `vk == 0` means no shortcut.
pub struct MuteKeyConfig {
    pub mods: AtomicU32,
    pub vk: AtomicU32,
    /// Hold to talk: the mic is open only while the shortcut is held.
    pub hold: AtomicBool,
    pub overlay: AtomicBool,
    /// Overlay top-left in screen pixels; `i32::MIN` = default (top centre of the main screen).
    pub overlay_x: AtomicI32,
    pub overlay_y: AtomicI32,
    /// Overlay size in percent of the default (40..=300).
    pub overlay_scale: AtomicU32,
    /// While true the overlay is shown, can be dragged to move it, and its edges and
    /// corners resize it (aspect ratio locked).
    pub adjusting: AtomicBool,
    /// True during a resize drag, so the tray timer does not fight the user (internal).
    pub sizing: AtomicBool,
    /// Icon-only style instead of the MIC MUTED box.
    pub overlay_icon: AtomicBool,
    /// Flash the dot (box style) or the icon while muted.
    pub overlay_flash: AtomicBool,
    /// Say so when someone talks while muted, also with the indicator switched off.
    pub talk_notice: AtomicBool,
    /// Someone talks while muted right now (internal).
    pub talking: AtomicBool,
    /// The "off" half of the flash (internal).
    pub blink_dim: AtomicBool,
    /// False when Windows refused the shortcut (another app already uses it).
    pub registered: AtomicBool,
}

impl Default for MuteKeyConfig {
    fn default() -> Self {
        MuteKeyConfig {
            mods: AtomicU32::new(0),
            vk: AtomicU32::new(0),
            hold: AtomicBool::new(false),
            overlay: AtomicBool::new(true),
            overlay_x: AtomicI32::new(i32::MIN),
            overlay_y: AtomicI32::new(i32::MIN),
            overlay_scale: AtomicU32::new(100),
            adjusting: AtomicBool::new(false),
            sizing: AtomicBool::new(false),
            overlay_icon: AtomicBool::new(false),
            overlay_flash: AtomicBool::new(true),
            talk_notice: AtomicBool::new(true),
            talking: AtomicBool::new(false),
            blink_dim: AtomicBool::new(false),
            registered: AtomicBool::new(true),
        }
    }
}

/// RegisterHotKey modifier bits.
pub const MOD_ALT: u32 = 0x1;
pub const MOD_CONTROL: u32 = 0x2;
pub const MOD_SHIFT: u32 = 0x4;
pub const MOD_WIN: u32 = 0x8;

impl SystemTray {
    /// Without an icon or a thread.
    #[cfg(test)]
    pub fn idle() -> Self {
        SystemTray { cmd_rx: unbounded().1, tray_hwnd: Default::default(), thread: None, mute_cfg: Default::default() }
    }

    pub fn start(ctx: egui::Context, params: Arc<Params>, quitting: Arc<AtomicBool>) -> Self {
        let (cmd_tx, cmd_rx) = unbounded();
        let tray_hwnd = Arc::new(AtomicIsize::new(0));
        let hwnd_slot = tray_hwnd.clone();
        let mute_cfg = Arc::new(MuteKeyConfig::default());
        let cfg = mute_cfg.clone();
        let thread = thread::Builder::new()
            .name("voice-tray".into())
            .spawn(move || run_tray(ctx, params, quitting, cmd_tx, hwnd_slot, cfg))
            .ok();
        SystemTray {
            cmd_rx,
            tray_hwnd,
            thread,
            mute_cfg,
        }
    }

    /// Set the global mute shortcut (`vk == 0` for none) and the overlay options.
    #[allow(clippy::too_many_arguments)]
    pub fn set_mute_key(&self, mods: u32, vk: u32, overlay: bool, pos: Option<[i32; 2]>, scale: u32, adjusting: bool, icon: bool, flash: bool, talk_notice: bool, hold: bool) {
        let c = &self.mute_cfg;
        c.hold.store(hold && vk != 0, Ordering::Relaxed);
        c.talk_notice.store(talk_notice, Ordering::Relaxed);
        c.overlay_icon.store(icon, Ordering::Relaxed);
        c.overlay_flash.store(flash, Ordering::Relaxed);
        c.mods.store(mods, Ordering::Relaxed);
        c.vk.store(vk, Ordering::Relaxed);
        c.overlay.store(overlay, Ordering::Relaxed);
        let [x, y] = pos.unwrap_or([i32::MIN, i32::MIN]);
        c.overlay_x.store(x, Ordering::Relaxed);
        c.overlay_y.store(y, Ordering::Relaxed);
        c.overlay_scale.store(scale.clamp(40, 300), Ordering::Relaxed);
        c.adjusting.store(adjusting, Ordering::Relaxed);
        let hwnd = self.tray_hwnd.load(Ordering::Relaxed);
        if hwnd != 0 {
            unsafe {
                PostMessageW(hwnd, WM_MUTE_KEY_CHANGED, 0, 0);
            }
        } else {
            c.registered.store(true, Ordering::Relaxed);
        }
    }

    /// Where the user dragged the overlay and how big they made it.
    pub fn overlay_geometry(&self) -> (Option<[i32; 2]>, u32) {
        let c = &self.mute_cfg;
        let (x, y) = (c.overlay_x.load(Ordering::Relaxed), c.overlay_y.load(Ordering::Relaxed));
        let pos = if x == i32::MIN { None } else { Some([x, y]) };
        (pos, c.overlay_scale.load(Ordering::Relaxed))
    }

    /// False when Windows would not give us the chosen shortcut.
    pub fn mute_key_ok(&self) -> bool {
        self.mute_cfg.vk.load(Ordering::Relaxed) == 0 || self.mute_cfg.registered.load(Ordering::Relaxed)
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
const WM_QUIT_REQUEST: u32 = WM_APP + 4;
const WM_MUTE_KEY_CHANGED: u32 = WM_APP + 3;
const WM_HOTKEY: u32 = 0x0312;
const WM_TIMER: u32 = 0x0113;
const WM_PAINT: u32 = 0x000F;
const WM_ERASEBKGND: u32 = 0x0014;
const HOTKEY_MUTE: i32 = 1;
const MOD_NOREPEAT: u32 = 0x4000;
const OVERLAY_TIMER: usize = 7;
const HOLD_TIMER: usize = 8;
/// How often a held key is looked at, ms.
const HOLD_EVERY: u32 = 20;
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
    fn RegisterHotKey(h_wnd: isize, id: i32, fs_modifiers: u32, vk: u32) -> i32;
    fn UnregisterHotKey(h_wnd: isize, id: i32) -> i32;
    fn KillTimer(h_wnd: isize, id: usize) -> i32;
    fn SetTimer(h_wnd: isize, id: usize, elapse: u32, func: *const c_void) -> usize;
    fn SetWindowPos(h_wnd: isize, after: isize, x: i32, y: i32, cx: i32, cy: i32, flags: u32) -> i32;
    fn SetLayeredWindowAttributes(h_wnd: isize, key: u32, alpha: u8, flags: u32) -> i32;
    fn SystemParametersInfoW(action: u32, param: u32, pv: *mut c_void, win_ini: u32) -> i32;
    fn GetDpiForSystem() -> u32;
    fn BeginPaint(h_wnd: isize, ps: *mut PaintStruct) -> isize;
    fn EndPaint(h_wnd: isize, ps: *const PaintStruct) -> i32;
    fn FillRect(hdc: isize, rc: *const Rect, brush: isize) -> i32;
    fn GetClientRect(h_wnd: isize, rc: *mut Rect) -> i32;
    fn GetWindowRect(h_wnd: isize, rc: *mut Rect) -> i32;
    fn InvalidateRect(h_wnd: isize, rc: *const Rect, erase: i32) -> i32;
    fn MonitorFromPoint(pt: Point, flags: u32) -> isize;
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct Rect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

#[repr(C)]
struct PaintStruct {
    hdc: isize,
    erase: i32,
    rc: Rect,
    restore: i32,
    inc_update: i32,
    reserved: [u8; 32],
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
    fn CreateSolidBrush(color: u32) -> isize;
    fn SetTextColor(hdc: isize, color: u32) -> u32;
    fn SetBkMode(hdc: isize, mode: i32) -> i32;
    fn SelectObject(hdc: isize, h: isize) -> isize;
    fn GetStockObject(i: i32) -> isize;
    fn SetTextAlign(hdc: isize, align: u32) -> u32;
    fn CreateCompatibleDC(hdc: isize) -> isize;
    fn CreateCompatibleBitmap(hdc: isize, w: i32, h: i32) -> isize;
    fn DeleteDC(hdc: isize) -> i32;
    fn SetStretchBltMode(hdc: isize, mode: i32) -> i32;
    fn SetBrushOrgEx(hdc: isize, x: i32, y: i32, pt: *mut Point) -> i32;
    fn StretchBlt(dst: isize, x: i32, y: i32, w: i32, h: i32, src: isize, sx: i32, sy: i32, sw: i32, sh: i32, rop: u32) -> i32;
    fn CreatePen(style: i32, width: i32, color: u32) -> isize;
    fn Ellipse(hdc: isize, l: i32, t: i32, r: i32, b: i32) -> i32;
    fn RoundRect(hdc: isize, l: i32, t: i32, r: i32, b: i32, w: i32, h: i32) -> i32;
    fn Arc(hdc: isize, l: i32, t: i32, r: i32, b: i32, x1: i32, y1: i32, x2: i32, y2: i32) -> i32;
    fn MoveToEx(hdc: isize, x: i32, y: i32, pt: *mut Point) -> i32;
    fn LineTo(hdc: isize, x: i32, y: i32) -> i32;
    fn TextOutW(hdc: isize, x: i32, y: i32, s: *const u16, n: i32) -> i32;
    fn GetTextExtentPoint32W(hdc: isize, s: *const u16, n: i32, size: *mut Size) -> i32;
    fn CreateFontW(h: i32, w: i32, esc: i32, orient: i32, weight: i32, italic: u32, underline: u32, strike: u32, charset: u32, out_prec: u32, clip_prec: u32, quality: u32, pitch: u32, face: *const u16) -> isize;
}

#[link(name = "kernel32")]
extern "system" {
    fn CreateMutexW(lp_mutex_attributes: *const c_void, b_initial_owner: i32, lp_name: *const u16) -> isize;
    fn GetLastError() -> u32;
    fn CloseHandle(h_object: isize) -> i32;
}

const GWLP_USERDATA: i32 = -21;

/// Hold to talk while the mic is open: waits for the key to be let go.
#[derive(Default)]
struct Held {
    open: bool,
    up: u32,
}

impl Held {
    /// The mic stays open this many looks after the key is let go (200 ms), so the end of the
    /// last word is not cut off.
    const TAIL: u32 = 200 / HOLD_EVERY;

    fn press(&mut self) {
        *self = Held { open: true, up: 0 };
    }

    /// `down` = the key is still held. True once, when the mic has to close.
    fn look(&mut self, down: bool) -> bool {
        self.up = if down { 0 } else { self.up + 1 };
        self.open && self.up > Self::TAIL && {
            self.open = false;
            true
        }
    }
}

/// Is the shortcut's key or button down? A mouse button is kept from Windows by our hook, so
/// only the hook knows about it.
fn shortcut_down(vk: u32) -> bool {
    if is_mouse_vk(vk) {
        SWALLOWED_DOWN.load(Ordering::Relaxed)
    } else {
        unsafe { GetAsyncKeyState(vk as i32) as u16 & 0x8000 != 0 }
    }
}

struct TrayState {
    ctx: egui::Context,
    params: Arc<Params>,
    quitting: Arc<AtomicBool>,
    cmd_tx: Sender<TrayCmd>,
    hicon: isize,
    mute_cfg: Arc<MuteKeyConfig>,
    overlay_hwnd: isize,
    held: Held,
    /// Last applied (x, y, w, h, adjusting) while visible.
    overlay_shown: Option<(i32, i32, i32, i32, bool, bool)>,
    blink_ticks: u32,
}

/// Register (or clear) the global mute shortcut on the tray window's thread.
/// Keyboard keys use RegisterHotKey. Windows cannot register a mouse button or a lone
/// modifier key (e.g. Right Ctrl), so those use low-level input hooks instead.
unsafe fn apply_mute_key(hwnd: isize, cfg: &MuteKeyConfig) {
    UnregisterHotKey(hwnd, HOTKEY_MUTE);
    remove_input_hooks();
    let vk = cfg.vk.load(Ordering::Relaxed);
    let mods = cfg.mods.load(Ordering::Relaxed);
    let ok = if vk == 0 {
        true
    } else if is_mouse_vk(vk) || is_lone_modifier_vk(vk) {
        HOOK_VK.store(vk, Ordering::Relaxed);
        HOOK_MODS.store(mods, Ordering::Relaxed);
        HOOK_HWND.store(hwnd, Ordering::Relaxed);
        let hmod = GetModuleHandleW(std::ptr::null());
        let h = if is_mouse_vk(vk) {
            let h = SetWindowsHookExW(WH_MOUSE_LL, mouse_hook_proc, hmod, 0);
            MOUSE_HOOK.store(h, Ordering::Relaxed);
            h
        } else {
            let h = SetWindowsHookExW(WH_KEYBOARD_LL, key_hook_proc, hmod, 0);
            KEY_HOOK.store(h, Ordering::Relaxed);
            h
        };
        h != 0
    } else {
        RegisterHotKey(hwnd, HOTKEY_MUTE, mods | MOD_NOREPEAT, vk) != 0
    };
    cfg.registered.store(ok, Ordering::Relaxed);
}

// ---------------------------------------------------------------------------
// Mouse buttons and lone modifier keys as the mute shortcut (low-level hooks)
// ---------------------------------------------------------------------------

const WH_KEYBOARD_LL: i32 = 13;
const WH_MOUSE_LL: i32 = 14;
const WM_KEYDOWN: usize = 0x0100;
const WM_KEYUP: usize = 0x0101;
const WM_SYSKEYDOWN: usize = 0x0104;
const WM_SYSKEYUP: usize = 0x0105;
const WM_MBUTTONDOWN: usize = 0x0207;
const WM_MBUTTONUP: usize = 0x0208;
const WM_XBUTTONDOWN: usize = 0x020B;
const WM_XBUTTONUP: usize = 0x020C;

pub const VK_MBUTTON: u32 = 0x04;
pub const VK_XBUTTON1: u32 = 0x05;
pub const VK_XBUTTON2: u32 = 0x06;

static HOOK_VK: AtomicU32 = AtomicU32::new(0);
static HOOK_MODS: AtomicU32 = AtomicU32::new(0);
static HOOK_HWND: AtomicIsize = AtomicIsize::new(0);
static MOUSE_HOOK: AtomicIsize = AtomicIsize::new(0);
static KEY_HOOK: AtomicIsize = AtomicIsize::new(0);
/// The shortcut's press was swallowed, so its release is swallowed too (no stray "up").
static SWALLOWED_DOWN: AtomicBool = AtomicBool::new(false);
/// The lone modifier is held (so auto-repeat does not toggle mute again).
static KEY_HELD: AtomicBool = AtomicBool::new(false);

#[repr(C)]
struct MsllHookStruct {
    pt: Point,
    mouse_data: u32,
    flags: u32,
    time: u32,
    extra: usize,
}

#[repr(C)]
struct KbdllHookStruct {
    vk_code: u32,
    scan_code: u32,
    flags: u32,
    time: u32,
    extra: usize,
}

#[link(name = "user32")]
extern "system" {
    fn SetWindowsHookExW(id: i32, proc_: unsafe extern "system" fn(i32, usize, isize) -> isize, hmod: isize, thread_id: u32) -> isize;
    fn UnhookWindowsHookEx(hhk: isize) -> i32;
    fn CallNextHookEx(hhk: isize, code: i32, wparam: usize, lparam: isize) -> isize;
    fn GetAsyncKeyState(vk: i32) -> i16;
    fn MapVirtualKeyW(code: u32, map_type: u32) -> u32;
    fn GetKeyNameTextW(lparam: i32, buf: *mut u16, size: i32) -> i32;
}

pub fn is_mouse_vk(vk: u32) -> bool {
    matches!(vk, VK_MBUTTON | VK_XBUTTON1 | VK_XBUTTON2)
}

/// Left/right Shift, Ctrl, Alt and Windows keys pressed on their own.
pub fn is_lone_modifier_vk(vk: u32) -> bool {
    matches!(vk, 0xA0..=0xA5 | 0x5B | 0x5C)
}

/// Ctrl / Alt / Shift / Win held right now, as RegisterHotKey modifier bits.
pub fn held_modifiers() -> u32 {
    let down = |vk: i32| unsafe { GetAsyncKeyState(vk) as u16 & 0x8000 != 0 };
    let mut m = 0;
    if down(0x11) {
        m |= MOD_CONTROL;
    }
    if down(0x12) {
        m |= MOD_ALT;
    }
    if down(0x10) {
        m |= MOD_SHIFT;
    }
    if down(0x5B) || down(0x5C) {
        m |= MOD_WIN;
    }
    m
}

/// True while the key or mouse button `vk` is held down, anywhere on the system.
pub fn vk_down(vk: u32) -> bool {
    unsafe { GetAsyncKeyState(vk as i32) as u16 & 0x8000 != 0 }
}

/// Display name of a virtual key, in capitals ("F13", "NUM 5", "MOUSE BUTTON 4", "RIGHT CTRL").
pub fn vk_name(vk: u32) -> String {
    let fixed = match vk {
        VK_MBUTTON => Some("MIDDLE MOUSE BUTTON"),
        VK_XBUTTON1 => Some("MOUSE BUTTON 4 (BACK)"),
        VK_XBUTTON2 => Some("MOUSE BUTTON 5 (FORWARD)"),
        0xA0 => Some("LEFT SHIFT"),
        0xA1 => Some("RIGHT SHIFT"),
        0xA2 => Some("LEFT CTRL"),
        0xA3 => Some("RIGHT CTRL"),
        0xA4 => Some("LEFT ALT"),
        0xA5 => Some("RIGHT ALT"),
        0x5B => Some("LEFT WINDOWS"),
        0x5C => Some("RIGHT WINDOWS"),
        0x13 => Some("PAUSE"),
        0x14 => Some("CAPS LOCK"),
        0x90 => Some("NUM LOCK"),
        0x91 => Some("SCROLL LOCK"),
        0x2C => Some("PRINT SCREEN"),
        0x5D => Some("MENU KEY"),
        0x20 => Some("SPACE"),
        0xAD => Some("VOLUME MUTE"),
        0xAE => Some("VOLUME DOWN"),
        0xAF => Some("VOLUME UP"),
        0xB0 => Some("NEXT TRACK"),
        0xB1 => Some("PREVIOUS TRACK"),
        0xB2 => Some("STOP MEDIA"),
        0xB3 => Some("PLAY / PAUSE"),
        _ => None,
    };
    if let Some(n) = fixed {
        return n.to_string();
    }
    if (0x70..=0x87).contains(&vk) {
        return format!("F{}", vk - 0x6F);
    }
    // Ask Windows for the key's name on this keyboard layout.
    let scan = unsafe { MapVirtualKeyW(vk, 0) };
    if scan != 0 {
        // Extended keys (arrows, Insert, Delete, Home, End, Page Up/Down, numpad Divide).
        let ext = matches!(vk, 0x21..=0x28 | 0x2D | 0x2E | 0x6F);
        let lparam = ((scan << 16) | if ext { 1 << 24 } else { 0 }) as i32;
        let mut buf = [0u16; 64];
        let n = unsafe { GetKeyNameTextW(lparam, buf.as_mut_ptr(), buf.len() as i32) };
        if n > 0 {
            return String::from_utf16_lossy(&buf[..n as usize]).to_uppercase();
        }
    }
    format!("KEY {vk:#04X}")
}

unsafe fn remove_input_hooks() {
    for slot in [&MOUSE_HOOK, &KEY_HOOK] {
        let h = slot.swap(0, Ordering::Relaxed);
        if h != 0 {
            UnhookWindowsHookEx(h);
        }
    }
    SWALLOWED_DOWN.store(false, Ordering::Relaxed);
    KEY_HELD.store(false, Ordering::Relaxed);
}

fn post_mute_toggle() {
    let hwnd = HOOK_HWND.load(Ordering::Relaxed);
    if hwnd != 0 {
        unsafe {
            PostMessageW(hwnd, WM_HOTKEY, HOTKEY_MUTE as usize, 0);
        }
    }
}

/// Mouse button shortcut: toggles on press (with the chosen modifiers held) and swallows
/// that press and its release, so the button does not also act as Back / Forward.
unsafe extern "system" fn mouse_hook_proc(code: i32, wparam: usize, lparam: isize) -> isize {
    if code >= 0 && lparam != 0 {
        let info = &*(lparam as *const MsllHookStruct);
        let (vk, down) = match wparam {
            WM_MBUTTONDOWN => (VK_MBUTTON, true),
            WM_MBUTTONUP => (VK_MBUTTON, false),
            WM_XBUTTONDOWN | WM_XBUTTONUP => {
                let which = (info.mouse_data >> 16) & 0xFFFF;
                (if which == 2 { VK_XBUTTON2 } else { VK_XBUTTON1 }, wparam == WM_XBUTTONDOWN)
            }
            _ => (0, false),
        };
        if vk != 0 && vk == HOOK_VK.load(Ordering::Relaxed) {
            if down && held_modifiers() == HOOK_MODS.load(Ordering::Relaxed) {
                SWALLOWED_DOWN.store(true, Ordering::Relaxed);
                post_mute_toggle();
                return 1;
            }
            if !down && SWALLOWED_DOWN.swap(false, Ordering::Relaxed) {
                return 1;
            }
        }
    }
    CallNextHookEx(0, code, wparam, lparam)
}

/// Lone modifier key shortcut (e.g. Right Ctrl): toggles once per press. The key still
/// reaches other apps, so it keeps working as a modifier there.
unsafe extern "system" fn key_hook_proc(code: i32, wparam: usize, lparam: isize) -> isize {
    if code >= 0 && lparam != 0 {
        let info = &*(lparam as *const KbdllHookStruct);
        if info.vk_code == HOOK_VK.load(Ordering::Relaxed) {
            match wparam {
                WM_KEYDOWN | WM_SYSKEYDOWN => {
                    if !KEY_HELD.swap(true, Ordering::Relaxed) {
                        post_mute_toggle();
                    }
                }
                WM_KEYUP | WM_SYSKEYUP => KEY_HELD.store(false, Ordering::Relaxed),
                _ => {}
            }
        }
    }
    CallNextHookEx(0, code, wparam, lparam)
}

/// Show the MUTED overlay while the mic is muted and the overlay is enabled (or while the
/// user is placing it); hide it otherwise. Normally click-through and never takes focus.
unsafe fn sync_overlay(st: &mut TrayState) {
    if st.overlay_hwnd == 0 {
        return;
    }
    let c = &st.mute_cfg;
    let adjusting = c.adjusting.load(Ordering::Relaxed);
    let muted = st.params.muted.load(Ordering::Relaxed);
    let talking = !adjusting && muted && c.talk_notice.load(Ordering::Relaxed) && st.params.talking_muted.load(Ordering::Relaxed);
    if c.talking.swap(talking, Ordering::Relaxed) != talking {
        InvalidateRect(st.overlay_hwnd, std::ptr::null(), 0);
    }
    let want = adjusting || talking || (c.overlay.load(Ordering::Relaxed) && muted);
    if !want {
        if st.overlay_shown.take().is_some() {
            ShowWindow(st.overlay_hwnd, SW_HIDE);
        }
        return;
    }
    let mut wa = Rect::default();
    SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut wa as *mut Rect as *mut c_void, 0);
    let scale = GetDpiForSystem().max(96) as f32 / 96.0 * c.overlay_scale.load(Ordering::Relaxed) as f32 / 100.0;
    let icon = c.overlay_icon.load(Ordering::Relaxed);
    if adjusting && c.sizing.load(Ordering::Relaxed) {
        return; // the user is dragging an edge; WM_SIZING keeps the shape and stores the size
    }
    // Adjust mode shows the real indicator, so what you resize is what you get.
    let (bw, bh) = overlay_base_size(icon);
    let (w, h) = ((bw * scale).round() as i32, (bh * scale).round() as i32);
    // Flash about once a second (the timer ticks every 150 ms).
    st.blink_ticks = st.blink_ticks.wrapping_add(1);
    // With hold to talk, muted is how it should be: only talking while muted flashes.
    let flash = c.overlay_flash.load(Ordering::Relaxed) && (talking || !c.hold.load(Ordering::Relaxed));
    let dim = flash && !adjusting && (st.blink_ticks / if talking { 2 } else { 4 }) % 2 == 1;
    if c.blink_dim.swap(dim, Ordering::Relaxed) != dim {
        InvalidateRect(st.overlay_hwnd, std::ptr::null(), 0);
    }
    let (mut x, mut y) = (c.overlay_x.load(Ordering::Relaxed), c.overlay_y.load(Ordering::Relaxed));
    // Default spot, or the saved one is no longer on any screen.
    if x == i32::MIN || MonitorFromPoint(Point { x: x + w / 2, y: y + h / 2 }, 0) == 0 {
        x = wa.left + (wa.right - wa.left - w) / 2;
        y = wa.top + (10.0 * scale) as i32;
    }
    let now = (x, y, w, h, adjusting, icon);
    if st.overlay_shown == Some(now) {
        return;
    }
    let ex = WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | if adjusting { 0 } else { WS_EX_TRANSPARENT };
    SetWindowLongPtrW(st.overlay_hwnd, GWL_EXSTYLE, ex as isize);
    SetWindowPos(st.overlay_hwnd, HWND_TOPMOST, x, y, w, h, SWP_NOACTIVATE | SWP_SHOWWINDOW | SWP_FRAMECHANGED);
    InvalidateRect(st.overlay_hwnd, std::ptr::null(), 1);
    if st.overlay_shown.is_none() {
        ShowWindow(st.overlay_hwnd, SW_SHOWNOACTIVATE);
    }
    st.overlay_shown = Some(now);
}

/// Indicator size at 100% and 96 DPI.
fn overlay_base_size(icon: bool) -> (f32, f32) {
    if icon {
        (44.0, 44.0)
    } else {
        (178.0, 34.0)
    }
}

unsafe extern "system" fn overlay_proc(hwnd: isize, msg: u32, wparam: usize, lparam: isize) -> isize {
    let cfg = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const MuteKeyConfig;
    if msg == WM_NCHITTEST {
        // Only reached while adjusting (otherwise the window is click-through):
        // edges and corners resize like a window, anywhere else drags it.
        let (mx, my) = ((lparam & 0xFFFF) as u16 as i16 as i32, ((lparam >> 16) & 0xFFFF) as u16 as i16 as i32);
        let mut r = Rect::default();
        GetWindowRect(hwnd, &mut r);
        let grip = ((r.right - r.left).min(r.bottom - r.top) / 3).clamp(6, 14);
        let (l, rt, t, b) = (mx < r.left + grip, mx >= r.right - grip, my < r.top + grip, my >= r.bottom - grip);
        return match (l, rt, t, b) {
            (true, _, true, _) => HTTOPLEFT,
            (_, true, true, _) => HTTOPRIGHT,
            (true, _, _, true) => HTBOTTOMLEFT,
            (_, true, _, true) => HTBOTTOMRIGHT,
            (true, ..) => HTLEFT,
            (_, true, ..) => HTRIGHT,
            (_, _, true, _) => HTTOP,
            (_, _, _, true) => HTBOTTOM,
            _ => HTCAPTION,
        };
    }
    if !cfg.is_null() && (msg == WM_ENTERSIZEMOVE || msg == WM_EXITSIZEMOVE) {
        (*cfg).sizing.store(msg == WM_ENTERSIZEMOVE, Ordering::Relaxed);
        return 0;
    }
    if msg == WM_SIZING && !cfg.is_null() {
        // Keep the indicator's proportions whichever edge or corner is dragged.
        let c = &*cfg;
        let r = &mut *(lparam as *mut Rect);
        let (bw, bh) = overlay_base_size(c.overlay_icon.load(Ordering::Relaxed));
        let dpi = GetDpiForSystem().max(96) as f32 / 96.0;
        let edge = wparam as u32;
        let (cw, ch) = ((r.right - r.left) as f32, (r.bottom - r.top) as f32);
        // Top and bottom edges drive by height; everything else by width.
        let mut pct = if edge == WMSZ_TOP || edge == WMSZ_BOTTOM { ch / (bh * dpi) } else { cw / (bw * dpi) } * 100.0;
        pct = pct.clamp(40.0, 300.0);
        let (nw, nh) = ((bw * dpi * pct / 100.0).round() as i32, (bh * dpi * pct / 100.0).round() as i32);
        if matches!(edge, WMSZ_LEFT | WMSZ_TOPLEFT | WMSZ_BOTTOMLEFT) {
            r.left = r.right - nw;
        } else {
            r.right = r.left + nw;
        }
        if matches!(edge, WMSZ_TOP | WMSZ_TOPLEFT | WMSZ_TOPRIGHT) {
            r.top = r.bottom - nh;
        } else {
            r.bottom = r.top + nh;
        }
        c.overlay_scale.store(pct.round() as u32, Ordering::Relaxed);
        c.overlay_x.store(r.left, Ordering::Relaxed);
        c.overlay_y.store(r.top, Ordering::Relaxed);
        return 1;
    }
    if msg == WM_SIZE {
        InvalidateRect(hwnd, std::ptr::null(), 0);
    }
    if msg == WM_MOVE && !cfg.is_null() && (*cfg).adjusting.load(Ordering::Relaxed) {
        let mut r = Rect::default();
        GetWindowRect(hwnd, &mut r);
        (*cfg).overlay_x.store(r.left, Ordering::Relaxed);
        (*cfg).overlay_y.store(r.top, Ordering::Relaxed);
        return 0;
    }
    if msg == WM_ERASEBKGND {
        return 1;
    }
    if msg == WM_PAINT {
        let mut ps: PaintStruct = std::mem::zeroed();
        let hdc = BeginPaint(hwnd, &mut ps);
        let mut rc = Rect::default();
        GetClientRect(hwnd, &mut rc);
        let (adjusting, icon, dim, talking) = if cfg.is_null() {
            (false, false, false, false)
        } else {
            let c = &*cfg;
            (c.adjusting.load(Ordering::Relaxed), c.overlay_icon.load(Ordering::Relaxed), c.blink_dim.load(Ordering::Relaxed), c.talking.load(Ordering::Relaxed))
        };
        // Draw at 4x into memory and scale down with averaging: smooth edges and crisp text
        // at every size (plain GDI shapes have no anti-aliasing).
        const SS: i32 = 4;
        let (w, h) = (rc.right - rc.left, rc.bottom - rc.top);
        let mem = CreateCompatibleDC(hdc);
        let bmp = CreateCompatibleBitmap(hdc, w * SS, h * SS);
        let old_bmp = SelectObject(mem, bmp);
        paint_overlay(mem, Rect { left: 0, top: 0, right: w * SS, bottom: h * SS }, adjusting, icon, dim, talking);
        SetStretchBltMode(hdc, HALFTONE);
        SetBrushOrgEx(hdc, 0, 0, std::ptr::null_mut());
        StretchBlt(hdc, 0, 0, w, h, mem, 0, 0, w * SS, h * SS, SRCCOPY);
        SelectObject(mem, old_bmp);
        DeleteObject(bmp);
        DeleteDC(mem);
        EndPaint(hwnd, &ps);
        return 0;
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

const WHITE: u32 = 0x00FF_FFFF;
const RED: u32 = 0x0000_1CE6; // RGB(230, 28, 0) as 0x00BBGGRR

/// Red box with a white dot and MIC MUTED, centred as one group; or a crossed-out mic icon.
/// `dim` is the "off" half of the flash: the dot (text style) or the icon goes faint.
/// `talking`: someone talks while muted, so the colours are swapped and the text says so.
unsafe fn paint_overlay(hdc: isize, rc: Rect, adjusting: bool, icon: bool, dim: bool, talking: bool) {
    let (w, h) = (rc.right - rc.left, rc.bottom - rc.top);
    let (paper, full, faint_icon, faint_dot) = if talking { (WHITE, RED, 0x0090_90F0, 0x00C0_C0FA) } else { (RED, WHITE, 0x0090_90F0, 0x0070_6AF0) };
    let red = CreateSolidBrush(paper);
    FillRect(hdc, &rc, red);
    DeleteObject(red);
    let null_pen = GetStockObject(NULL_PEN);
    if adjusting {
        // White frame and corner squares: it can be moved and resized.
        let t = (h / 22).max(3);
        let white = CreateSolidBrush(WHITE);
        for e in [
            Rect { left: 0, top: 0, right: w, bottom: t },
            Rect { left: 0, top: h - t, right: w, bottom: h },
            Rect { left: 0, top: 0, right: t, bottom: h },
            Rect { left: w - t, top: 0, right: w, bottom: h },
        ] {
            FillRect(hdc, &e, white);
        }
        let g = (h / 5).max(8);
        for (gx, gy) in [(0, 0), (w - g, 0), (0, h - g), (w - g, h - g)] {
            FillRect(hdc, &Rect { left: gx, top: gy, right: gx + g, bottom: gy + g }, white);
        }
        DeleteObject(white);
    }
    if icon {
        let ink = if dim { faint_icon } else { full }; // faint pink-white while dimmed
        let u = h as f32 / 44.0;
        let px = |v: f32| (v * u).round() as i32;
        let cx = w / 2;
        // Capsule (mic head).
        let brush = CreateSolidBrush(ink);
        let ob = SelectObject(hdc, brush);
        let op = SelectObject(hdc, null_pen);
        RoundRect(hdc, cx - px(6.0), px(8.0), cx + px(6.0), px(27.0), px(12.0), px(12.0));
        SelectObject(hdc, op);
        SelectObject(hdc, ob);
        DeleteObject(brush);
        // Holder arc, stem and base.
        let pen = CreatePen(0, px(2.6).max(2), ink);
        let op = SelectObject(hdc, pen);
        let ob = SelectObject(hdc, GetStockObject(NULL_BRUSH));
        // Counter-clockwise from left to right = the lower half (the U under the capsule).
        Arc(hdc, cx - px(10.5), px(10.0), cx + px(10.5), px(31.0), cx - px(10.5), px(20.0), cx + px(10.5), px(20.0));
        MoveToEx(hdc, cx, px(31.0), std::ptr::null_mut());
        LineTo(hdc, cx, px(36.0));
        MoveToEx(hdc, cx - px(6.0), px(36.0), std::ptr::null_mut());
        LineTo(hdc, cx + px(6.0), px(36.0));
        SelectObject(hdc, ob);
        SelectObject(hdc, op);
        DeleteObject(pen);
        // Slash: a red gap under a white bar so it reads on top of the mic.
        for (width, col) in [(px(7.0).max(4), paper), (px(3.0).max(2), ink)] {
            let pen = CreatePen(0, width, col);
            let op = SelectObject(hdc, pen);
            MoveToEx(hdc, cx - px(13.0), px(7.0), std::ptr::null_mut());
            LineTo(hdc, cx + px(13.0), px(37.0));
            SelectObject(hdc, op);
            DeleteObject(pen);
        }
        return;
    }
    let text = wide_z(if talking { "YOU ARE MUTED" } else { "MIC MUTED" });
    let n = text.len() as i32 - 1;
    let face = wide_z("Segoe UI");
    let dot = h * 34 / 100;
    let gap = dot * 7 / 10;
    // Largest font (up to half the height) whose text fits with side padding.
    let mut fh = h / 2;
    let (mut font, mut size) = (0isize, Size { cx: 0, cy: 0 });
    while fh >= 6 {
        font = CreateFontW(-fh, 0, 0, 0, 800, 0, 0, 0, 1, 0, 0, 4, 0, face.as_ptr());
        let old = SelectObject(hdc, font);
        GetTextExtentPoint32W(hdc, text.as_ptr(), n, &mut size);
        SelectObject(hdc, old);
        if dot + gap + size.cx <= w - h / 2 {
            break;
        }
        DeleteObject(font);
        font = 0;
        fh -= 1;
    }
    let x0 = (w - (dot + gap + size.cx)) / 2;
    if dot > 0 {
        // The "off" half of the flash is a faint dot, not a gap, so the group stays centred.
        let brush = CreateSolidBrush(if dim { faint_dot } else { full });
        let ob = SelectObject(hdc, brush);
        let op = SelectObject(hdc, null_pen);
        let top = (h - dot) / 2;
        Ellipse(hdc, x0, top, x0 + dot, top + dot);
        SelectObject(hdc, op);
        SelectObject(hdc, ob);
        DeleteObject(brush);
    }
    if font != 0 {
        let old = SelectObject(hdc, font);
        SetBkMode(hdc, 1);
        SetTextColor(hdc, full);
        // Baseline so the capitals (about 0.7 of the font height in Segoe UI) sit in the middle.
        SetTextAlign(hdc, TA_BASELINE);
        TextOutW(hdc, x0 + dot + gap, (h as f32 / 2.0 + fh as f32 * 0.35).round() as i32, text.as_ptr(), n);
        SelectObject(hdc, old);
        DeleteObject(font);
    }
}

#[repr(C)]
struct Size {
    cx: i32,
    cy: i32,
}

const NULL_PEN: i32 = 8;
const TA_BASELINE: u32 = 24;
const HALFTONE: i32 = 4;
const SRCCOPY: u32 = 0x00CC_0020;
const NULL_BRUSH: i32 = 5;

unsafe fn create_overlay(hinst: isize, cfg: *const MuteKeyConfig) -> isize {
    let cls = wide_z("AtomicVoiceMuteOverlay");
    let wc = WndClassW {
        style: 0,
        lpfn_wnd_proc: overlay_proc,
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
    let title = wide_z("Atomic Voice mute");
    let hwnd = CreateWindowExW(
        WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
        cls.as_ptr(),
        title.as_ptr(),
        WS_POPUP,
        0,
        0,
        10,
        10,
        0,
        0,
        hinst,
        std::ptr::null_mut(),
    );
    if hwnd != 0 {
        SetLayeredWindowAttributes(hwnd, 0, 235, LWA_ALPHA);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, cfg as isize);
    }
    hwnd
}

const WS_POPUP: u32 = 0x8000_0000;
const WS_EX_LAYERED: u32 = 0x0008_0000;
const WS_EX_TRANSPARENT: u32 = 0x0000_0020;
const WS_EX_TOPMOST: u32 = 0x0000_0008;
const WS_EX_TOOLWINDOW: u32 = 0x0000_0080;
const WS_EX_NOACTIVATE: u32 = 0x0800_0000;
const LWA_ALPHA: u32 = 0x2;
const HWND_TOPMOST: isize = -1;
const SWP_NOACTIVATE: u32 = 0x0010;
const SWP_SHOWWINDOW: u32 = 0x0040;
const SW_HIDE: i32 = 0;
const SW_SHOWNOACTIVATE: i32 = 4;
const SPI_GETWORKAREA: u32 = 0x0030;
const GWL_EXSTYLE: i32 = -20;
const SWP_FRAMECHANGED: u32 = 0x0020;
const WM_NCHITTEST: u32 = 0x0084;
const WM_MOVE: u32 = 0x0003;
const WM_SIZING: u32 = 0x0214;
const WM_SIZE: u32 = 0x0005;
const WM_ENTERSIZEMOVE: u32 = 0x0231;
const WM_EXITSIZEMOVE: u32 = 0x0232;
const HTCAPTION: isize = 2;
const HTLEFT: isize = 10;
const HTRIGHT: isize = 11;
const HTTOP: isize = 12;
const HTTOPLEFT: isize = 13;
const HTTOPRIGHT: isize = 14;
const HTBOTTOM: isize = 15;
const HTBOTTOMLEFT: isize = 16;
const HTBOTTOMRIGHT: isize = 17;
const WMSZ_LEFT: u32 = 1;
const WMSZ_TOP: u32 = 3;
const WMSZ_TOPLEFT: u32 = 4;
const WMSZ_TOPRIGHT: u32 = 5;
const WMSZ_BOTTOM: u32 = 6;
const WMSZ_BOTTOMLEFT: u32 = 7;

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
        let title = wide_z(crate::test_build::TITLE);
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

unsafe fn set_muted(st: &mut TrayState, muted: bool) {
    st.params.muted.store(muted, Ordering::Relaxed);
    let _ = st.cmd_tx.send(TrayCmd::Mute(muted));
    st.ctx.request_repaint();
    sync_overlay(st);
}

unsafe extern "system" fn wnd_proc(hwnd: isize, msg: u32, wparam: usize, lparam: isize) -> isize {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut TrayState;
    let tb_msg = TASKBAR_CREATED_MSG.load(Ordering::Relaxed);
    if tb_msg != 0 && msg == tb_msg && !ptr.is_null() {
        let st = &*ptr;
        add_tray_icon(hwnd, st.hicon);
        return 0;
    }
    if msg == WM_HOTKEY && wparam as i32 == HOTKEY_MUTE && !ptr.is_null() {
        let st = &mut *ptr;
        if st.mute_cfg.hold.load(Ordering::Relaxed) {
            st.held.press();
            SetTimer(hwnd, HOLD_TIMER, HOLD_EVERY, std::ptr::null());
            set_muted(st, false);
        } else {
            let muted = st.params.muted.load(Ordering::Relaxed);
            set_muted(st, !muted);
        }
        return 0;
    }
    if msg == WM_TIMER && wparam == HOLD_TIMER && !ptr.is_null() {
        let st = &mut *ptr;
        if st.held.look(shortcut_down(st.mute_cfg.vk.load(Ordering::Relaxed))) {
            set_muted(st, true);
        }
        if !st.held.open {
            KillTimer(hwnd, HOLD_TIMER);
        }
        return 0;
    }
    if msg == WM_MUTE_KEY_CHANGED && !ptr.is_null() {
        let st = &mut *ptr;
        if std::mem::take(&mut st.held).open {
            // Changed while it was held: nobody would notice the key being let go.
            KillTimer(hwnd, HOLD_TIMER);
            set_muted(st, true);
        }
        apply_mute_key(hwnd, &st.mute_cfg);
        sync_overlay(st);
        st.ctx.request_repaint();
        return 0;
    }
    if msg == WM_TIMER && wparam == OVERLAY_TIMER && !ptr.is_null() {
        // Follows mute changes made anywhere (app button, tray menu, shortcut).
        sync_overlay(&mut *ptr);
        return 0;
    }
    if msg == WM_QUIT_REQUEST && !ptr.is_null() {
        let st = &*ptr;
        let _ = st.cmd_tx.send(TrayCmd::QuitIfIdle);
        st.ctx.request_repaint();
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
                let hear_s = wide_z(if mon { "Monitor: ON" } else { "Monitor: OFF" });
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
                        let _ = st.cmd_tx.send(TrayCmd::Mute(!muted));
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
                        let title = wide_z(crate::test_build::TITLE);
                        let main_hwnd = FindWindowW(std::ptr::null(), title.as_ptr());
                        if main_hwnd != 0 {
                            PostMessageW(main_hwnd, WM_CLOSE, 0, 0);
                        }
                        st.ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        st.ctx.request_repaint();
                        PostMessageW(hwnd, WM_CLOSE, 0, 0);
                        // The app closes itself once a running take and the settings are saved;
                        // this only ends it if it hangs.
                        std::thread::spawn(|| {
                            std::thread::sleep(std::time::Duration::from_secs(8));
                            crate::applog::end_session("quit from the tray");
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
            UnregisterHotKey(hwnd, HOTKEY_MUTE);
            remove_input_hooks();
            let boxed = Box::from_raw(ptr);
            if boxed.overlay_hwnd != 0 {
                DestroyWindow(boxed.overlay_hwnd);
            }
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
    mute_cfg: Arc<MuteKeyConfig>,
) {
    unsafe {
        let hinst = GetModuleHandleW(std::ptr::null());
        let cls = wide_z(crate::test_build::TRAY_CLASS);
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

        let title = wide_z(crate::test_build::TRAY_TITLE);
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
            overlay_hwnd: create_overlay(hinst, Arc::as_ptr(&mute_cfg)),
            mute_cfg,
            held: Held::default(),
            overlay_shown: None,
            blink_ticks: 0,
        });
        apply_mute_key(hwnd, &state.mute_cfg);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(state) as isize);
        hwnd_slot.store(hwnd, Ordering::Relaxed);
        SetTimer(hwnd, OVERLAY_TIMER, 150, std::ptr::null());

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

/// Ask a running copy to quit cleanly (used by `AtomicVoice.exe --quit`).
pub fn request_quit_existing() {
    unsafe {
        let cls = wide_z(crate::test_build::TRAY_CLASS);
        let title = wide_z(crate::test_build::TRAY_TITLE);
        let tray_hwnd = FindWindowW(cls.as_ptr(), title.as_ptr());
        if tray_hwnd != 0 {
            PostMessageW(tray_hwnd, WM_QUIT_REQUEST, 0, 0);
        }
    }
}

/// Acquire the single-instance lock. If another instance is already running and
/// `notify_existing` is true, bring the existing window to the foreground.
pub fn acquire_single_instance(notify_existing: bool) -> Option<SingleInstanceGuard> {
    // Testing aid: AV_TEST_PROFILE runs a separate instance with its own settings folder, one
    // per folder.
    let name = match std::env::var("AV_TEST_PROFILE") {
        Ok(dir) => {
            let dir: String = dir.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
            format!("Local\\AtomicVoiceSingleInstanceMutex_Test{}", &dir[dir.len().saturating_sub(150)..])
        }
        Err(_) => "Local\\AtomicVoiceSingleInstanceMutex".to_string(),
    };
    let guard = acquire_named_mutex(&name);
    if guard.is_none() && notify_existing {
        unsafe {
            let cls = wide_z(crate::test_build::TRAY_CLASS);
            let title = wide_z(crate::test_build::TRAY_TITLE);
            let tray_hwnd = FindWindowW(cls.as_ptr(), title.as_ptr());
            if tray_hwnd != 0 {
                PostMessageW(tray_hwnd, WM_SHOW_EXISTING, 0, 0);
            } else {
                let win_title = wide_z(crate::test_build::TITLE);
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

    /// The whole way through a real tray window: `cargo test --lib hold_to_talk_live -- --ignored`.
    /// Nothing is typed: the window gets the message Windows sends for the shortcut (F24).
    #[test]
    #[ignore]
    fn hold_to_talk_live() {
        let params = Arc::new(Params::default());
        params.muted.store(true, Ordering::Relaxed);
        let tray = SystemTray::start(egui::Context::default(), params.clone(), Default::default());
        let wait = |ms| thread::sleep(std::time::Duration::from_millis(ms));
        while tray.tray_hwnd.load(Ordering::Relaxed) == 0 {
            wait(10);
        }
        let hwnd = tray.tray_hwnd.load(Ordering::Relaxed);
        let mutes = || tray.poll().into_iter().filter_map(|c| if let TrayCmd::Mute(m) = c { Some(m) } else { None }).collect::<Vec<_>>();
        let press = || unsafe {
            PostMessageW(hwnd, WM_HOTKEY, HOTKEY_MUTE as usize, 0);
        };
        let set = |hold| tray.set_mute_key(0, 0x87, false, None, 100, false, false, false, false, hold);
        set(true);
        wait(200);
        assert!(tray.mute_key_ok());
        press();
        wait(100);
        assert!(!params.muted.load(Ordering::Relaxed), "open");
        wait(500);
        assert!(params.muted.load(Ordering::Relaxed), "closed again, the key is not down");
        assert_eq!(mutes(), [false, true]);
        // Switched off while open: closed at once, and a press toggles again.
        press();
        wait(60);
        set(false);
        wait(60);
        assert_eq!(mutes(), [false, true]);
        press();
        wait(500);
        assert_eq!(mutes(), [false]);
        assert!(!params.muted.load(Ordering::Relaxed), "stays open");
    }

    #[test]
    fn hold_to_talk_closes_shortly_after_the_key_is_let_go() {
        let mut h = Held::default();
        assert!((0..100).all(|_| !h.look(false)), "nothing to close before a press");
        h.press();
        assert!((0..500).all(|_| !h.look(true)), "open as long as it is held");
        assert!((0..Held::TAIL).all(|_| !h.look(false)), "the last word is not cut off");
        assert!(h.look(false));
        assert!((0..100).all(|_| !h.look(false)), "closes once");
        // Let go and pressed again within the tail: it stays open.
        h.press();
        assert!((0..Held::TAIL).all(|_| !h.look(false)));
        h.press();
        assert!((0..Held::TAIL).all(|_| !h.look(false)) && h.look(false));
    }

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

#[cfg(test)]
mod overlay_tests {
    use super::*;

    #[link(name = "gdi32")]
    extern "system" {
        fn GetPixel(hdc: isize, x: i32, y: i32) -> u32;
    }
    extern "system" {
        fn GetDC(hwnd: isize) -> isize;
        fn ReleaseDC(hwnd: isize, hdc: isize) -> i32;
    }

    /// The marker's styles, drawn into memory (nothing appears on screen).
    /// `AV_OUT=<dir> cargo test --lib marker_colours` saves them as pictures.
    #[test]
    fn marker_colours_swap_while_talking() {
        for (icon, w, h) in [(false, 712, 136), (true, 176, 176)] {
            for (talking, dim) in [(false, false), (true, false), (true, true)] {
                let img = unsafe {
                    let screen = GetDC(0);
                    let mem = CreateCompatibleDC(screen);
                    let bmp = CreateCompatibleBitmap(screen, w, h);
                    let old = SelectObject(mem, bmp);
                    paint_overlay(mem, Rect { left: 0, top: 0, right: w, bottom: h }, false, icon, dim, talking);
                    let mut img = Vec::with_capacity((w * h * 3) as usize);
                    for i in 0..w * h {
                        img.extend_from_slice(&GetPixel(mem, i % w, i / w).to_le_bytes()[..3]);
                    }
                    SelectObject(mem, old);
                    DeleteObject(bmp);
                    DeleteDC(mem);
                    ReleaseDC(0, screen);
                    img
                };
                let paper = if talking { [255, 255, 255] } else { [230, 28, 0] };
                assert_eq!(img[..3], paper);
                let ink = img.chunks_exact(3).filter(|p| **p != paper).count() as f32 / (w * h) as f32;
                assert!((0.03..0.5).contains(&ink), "{ink}");
                if let Some(d) = std::env::var_os("AV_OUT") {
                    std::fs::write(std::path::Path::new(&d).join(format!("marker-{icon}-{talking}-{dim}.ppm")), [format!("P6 {w} {h} 255\n").into_bytes(), img].concat()).unwrap();
                }
            }
        }
    }
}
