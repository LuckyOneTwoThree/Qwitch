//! 悬浮胶囊驾驶舱窗口生命周期与跨平台定位/行为封装（M2）。
//!
//! 设计原则：
//! - **双窗口预热（零 Resize）**：`capsule` 贴边把手窗（`28×88`）与 `capsule-drawer` 抽屉窗（`352×480`）各自固定尺寸、永不缩放；开启时按需创建，关闭时双窗同时 `destroy()` 释放内存。
//! - **纯函数定位**：显示器工作区钳制、断连重置、四象限锚定缩放均抽为纯函数，便于单测验证。
//! - **无焦点打扰**：把手窗保持 `set_focusable(false)`；抽屉窗仅展开态切为可聚焦，配合 `Focused(false)` 与 `Esc` 先滑出再收起。
//! - **防闪烁与防误存**：模式切换期间设置 `capsule_blur_suppress_until_ms`（350ms），避免程序化切窗触发 blur 或把临时坐标写回 `app.settings`。

use std::sync::atomic::Ordering;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tauri::{
    AppHandle, Emitter, Manager, PhysicalPosition, Position, WebviewUrl, WebviewWindow,
    WebviewWindowBuilder,
};

use crate::commands::{AppState, SETTINGS_KEY};
use crate::domain::{AppSettingsDto, CapsuleWindowPos};

pub const CAPSULE_LABEL: &str = "capsule";
pub const CAPSULE_DRAWER_LABEL: &str = "capsule-drawer";
pub const CAPSULE_URL: &str = "index.html?view=capsule";
pub const DRAWER_CLOSE_ANIM_MS: u64 = 185;
pub const MACOS_DRAWER_OPEN_MS: f64 = 240.0;
pub const MACOS_DRAWER_CLOSE_MS: f64 = 220.0;
pub const MACOS_DRAWER_SLIDE_PT: f64 = 22.0;
pub const MACOS_HANDLE_SNAP_MS: f64 = 220.0;

pub const COLLAPSED_W: f64 = 284.0;
pub const COLLAPSED_H: f64 = 44.0;
pub const DOCKED_W: f64 = 28.0;
pub const DOCKED_H: f64 = 88.0;
pub const EXPANDED_W: f64 = 352.0;
pub const EXPANDED_DEFAULT_H: f64 = 480.0;
pub const EXPANDED_FIT_MIN_H: f64 = 120.0;
pub const EXPANDED_MIN_H: f64 = 220.0;
pub const EXPANDED_MAX_H: f64 = 520.0;

pub const MODE_COLLAPSED: u8 = 0;
pub const MODE_DOCKED_LEFT: u8 = 1;
pub const MODE_DOCKED_RIGHT: u8 = 2;
pub const MODE_EXPANDED: u8 = 3;

pub const DOCK_SIDE_RIGHT: u8 = 0;
pub const DOCK_SIDE_LEFT: u8 = 1;

pub const WORK_AREA_MARGIN_LOGICAL: f64 = 6.0;
pub const DEFAULT_DOCK_Y_RATIO: f64 = 0.42;
pub const DEFAULT_BOTTOM_MARGIN_LOGICAL: f64 = 24.0;
pub const DEFAULT_RIGHT_MARGIN_LOGICAL: f64 = 20.0;
pub const RESIZE_SUPPRESS_MS: u64 = 350;
pub const POS_SAVE_DEBOUNCE_MS: u64 = 140;
pub const EDGE_DOCK_THRESHOLD_LOGICAL: f64 = 12.0;

/// 显示器工作区（物理像素坐标）。
#[derive(Debug, Clone, PartialEq)]
pub struct WorkArea {
    pub name: Option<String>,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub scale_factor: f64,
}

impl WorkArea {
    pub fn contains_point(&self, px: f64, py: f64) -> bool {
        px >= self.x && px < self.x + self.width && py >= self.y && py < self.y + self.height
    }

    pub fn from_monitor(m: &tauri::Monitor) -> Self {
        let wa = m.work_area();
        Self {
            name: m.name().cloned(),
            x: wa.position.x as f64,
            y: wa.position.y as f64,
            width: wa.size.width as f64,
            height: wa.size.height as f64,
            scale_factor: m.scale_factor().max(0.5),
        }
    }
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn mode_code_from_str(mode: &str) -> Option<u8> {
    match mode.trim() {
        "collapsed" => Some(MODE_COLLAPSED),
        "docked_left" => Some(MODE_DOCKED_LEFT),
        "docked_right" => Some(MODE_DOCKED_RIGHT),
        "expanded" => Some(MODE_EXPANDED),
        _ => None,
    }
}

pub fn mode_str_from_code(code: u8) -> &'static str {
    match code {
        MODE_DOCKED_LEFT => "docked_left",
        MODE_DOCKED_RIGHT => "docked_right",
        MODE_EXPANDED => "expanded",
        _ => "collapsed",
    }
}

fn default_position_in_area(area: &WorkArea, win_w: f64, win_h: f64) -> (i32, i32) {
    let right_margin = DEFAULT_RIGHT_MARGIN_LOGICAL * area.scale_factor;
    let bottom_margin = DEFAULT_BOTTOM_MARGIN_LOGICAL * area.scale_factor;
    let margin = WORK_AREA_MARGIN_LOGICAL * area.scale_factor;
    let max_x = (area.x + area.width - win_w - margin).max(area.x + margin);
    let max_y = (area.y + area.height - win_h - margin).max(area.y + margin);
    let x = (area.x + area.width - win_w - right_margin).clamp(area.x + margin, max_x);
    let y = (area.y + area.height - win_h - bottom_margin).clamp(area.y + margin, max_y);
    (x.round() as i32, y.round() as i32)
}

fn clamp_position_in_area(area: &WorkArea, x: f64, y: f64, win_w: f64, win_h: f64) -> (i32, i32) {
    let margin = WORK_AREA_MARGIN_LOGICAL * area.scale_factor;
    let max_x = (area.x + area.width - win_w - margin).max(area.x + margin);
    let max_y = (area.y + area.height - win_h - margin).max(area.y + margin);
    (
        x.clamp(area.x + margin, max_x).round() as i32,
        y.clamp(area.y + margin, max_y).round() as i32,
    )
}

/// 校验并钳制已保存的胶囊坐标：
/// - 若坐标落在任一当前在线显示器内，钳制到该显示器工作区内（保留逻辑 6px 边距）；
/// - 若显示器已断连或坐标不可见，重置到主显示器右下角（右 20px / 底 24px）。
pub fn clamp_or_reset_position(
    saved: Option<&CapsuleWindowPos>,
    win_w_logical: f64,
    win_h_logical: f64,
    monitors: &[WorkArea],
    primary: Option<&WorkArea>,
) -> (i32, i32) {
    let fallback_area = primary.or_else(|| monitors.first());
    let Some(default_area) = fallback_area else {
        return saved.map(|p| (p.x, p.y)).unwrap_or((100, 100));
    };

    let Some(pos) = saved else {
        let w = win_w_logical * default_area.scale_factor;
        let h = win_h_logical * default_area.scale_factor;
        return default_position_in_area(default_area, w, h);
    };

    // 优先匹配保存时记录的显示器名称（且仍包含该点或为合理坐标），其次匹配坐标命中的任意在线显示器。
    let matched_area = pos
        .monitor_name
        .as_deref()
        .and_then(|saved_name| {
            monitors
                .iter()
                .find(|m| m.name.as_deref() == Some(saved_name))
                .filter(|m| m.contains_point(pos.x as f64, pos.y as f64))
        })
        .or_else(|| {
            monitors
                .iter()
                .find(|m| m.contains_point(pos.x as f64, pos.y as f64))
        });

    if let Some(area) = matched_area {
        let w = win_w_logical * area.scale_factor;
        let h = win_h_logical * area.scale_factor;
        clamp_position_in_area(area, pos.x as f64, pos.y as f64, w, h)
    } else {
        let w = win_w_logical * default_area.scale_factor;
        let h = win_h_logical * default_area.scale_factor;
        default_position_in_area(default_area, w, h)
    }
}

/// 四象限锚定缩放计算：
/// - 窗口中心在显示器右半边时，锚定右边缘（向左展开）；否则锚定左边缘（向右展开）；
/// - 窗口中心在显示器下半边时，锚定底边缘（向上展开）；否则锚定顶边缘（向下展开）；
/// - 最终结果钳制在显示器工作区 + 6px 边距内。
pub fn compute_resized_position(
    cur_x: f64,
    cur_y: f64,
    cur_w: f64,
    cur_h: f64,
    next_w: f64,
    next_h: f64,
    area: &WorkArea,
) -> (i32, i32) {
    let center_x = cur_x + cur_w / 2.0;
    let center_y = cur_y + cur_h / 2.0;
    let mon_mid_x = area.x + area.width / 2.0;
    let mon_mid_y = area.y + area.height / 2.0;

    let raw_x = if center_x >= mon_mid_x {
        cur_x + cur_w - next_w
    } else {
        cur_x
    };
    let raw_y = if center_y >= mon_mid_y {
        cur_y + cur_h - next_h
    } else {
        cur_y
    };

    clamp_position_in_area(area, raw_x, raw_y, next_w, next_h)
}

/// 判断折叠胶囊是否拖到显示器左右边缘阈值内，返回目标贴边模式。
pub fn detect_edge_dock(x: f64, win_w: f64, area: &WorkArea) -> Option<&'static str> {
    let thresh = EDGE_DOCK_THRESHOLD_LOGICAL * area.scale_factor;
    if x <= area.x + thresh {
        Some("docked_left")
    } else if x + win_w >= area.x + area.width - thresh {
        Some("docked_right")
    } else {
        None
    }
}

/// 判断点 `(px, py)` 是否落在矩形 `(rx, ry, rw, rh)` 内（含边界）。
pub fn point_in_rect(px: f64, py: f64, rx: f64, ry: f64, rw: f64, rh: f64) -> bool {
    px >= rx && px <= rx + rw && py >= ry && py <= ry + rh
}

#[cfg(target_os = "macos")]
static LAST_PANEL_MOUSEDOWN_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

#[cfg(target_os = "macos")]
fn macos_capsule_panel_class() -> Option<&'static objc2::runtime::AnyClass> {
    use objc2::ffi::{class_getInstanceSize, objc_getClass};
    use objc2::msg_send;
    use objc2::runtime::{AnyClass, AnyObject, Bool, ClassBuilder, Sel};
    use objc2::sel;
    use std::sync::OnceLock;

    static PANEL_CLS: OnceLock<Option<&'static AnyClass>> = OnceLock::new();
    *PANEL_CLS.get_or_init(|| {
        extern "C" fn returns_no(_this: *mut AnyObject, _sel: Sel) -> Bool {
            Bool::NO
        }
        extern "C" fn returns_yes(_this: *mut AnyObject, _sel: Sel) -> Bool {
            Bool::YES
        }
        extern "C" fn panel_send_event(this: *mut AnyObject, _sel: Sel, event: *mut AnyObject) {
            // SAFETY: AppKit invokes `sendEvent:` on the main thread with a live panel and event.
            unsafe {
                if !event.is_null() {
                    let ev_type: usize = msg_send![event, type];
                    // NSEventTypeLeftMouseDown = 1, NSEventTypeRightMouseDown = 3
                    if ev_type == 1 || ev_type == 3 {
                        LAST_PANEL_MOUSEDOWN_MS.store(now_ms(), Ordering::SeqCst);
                    }
                }
                if let Some(super_cls) = AnyClass::get(c"NSPanel") {
                    let this_ref = &*this;
                    let _: () = msg_send![super(this_ref, super_cls), sendEvent: event];
                }
            }
        }
        // SAFETY: Querying AppKit classes and verifying matching instance sizes before
        // registering an NSPanel subclass with fixed Objective-C method signatures.
        unsafe {
            if let Some(existing) = AnyClass::get(c"QwitchCapsulePanel") {
                return Some(existing);
            }
            let nspanel_ptr = objc_getClass(c"NSPanel".as_ptr());
            let nswindow_ptr = objc_getClass(c"NSWindow".as_ptr());
            if nspanel_ptr.is_null() || nswindow_ptr.is_null() {
                return None;
            }
            if class_getInstanceSize(nspanel_ptr) != class_getInstanceSize(nswindow_ptr) {
                return None;
            }
            let superclass = &*nspanel_ptr;
            let mut builder = ClassBuilder::new(c"QwitchCapsulePanel", superclass)?;
            builder.add_method(
                sel!(canBecomeKeyWindow),
                returns_no as extern "C" fn(*mut AnyObject, Sel) -> Bool,
            );
            builder.add_method(
                sel!(canBecomeMainWindow),
                returns_no as extern "C" fn(*mut AnyObject, Sel) -> Bool,
            );
            builder.add_method(
                sel!(becomesKeyOnlyIfNeeded),
                returns_yes as extern "C" fn(*mut AnyObject, Sel) -> Bool,
            );
            builder.add_method(
                sel!(worksWhenModal),
                returns_yes as extern "C" fn(*mut AnyObject, Sel) -> Bool,
            );
            builder.add_method(
                sel!(sendEvent:),
                panel_send_event as extern "C" fn(*mut AnyObject, Sel, *mut AnyObject),
            );
            Some(builder.register())
        }
    })
}

#[cfg(target_os = "macos")]
fn apply_macos_capsule_behavior_now(win: &WebviewWindow) {
    use objc2::ffi::{class_getName, object_getClass, object_setClass};
    use objc2::msg_send;
    use objc2::runtime::AnyObject;
    use objc2_app_kit::{
        NSFloatingWindowLevel, NSWindow, NSWindowCollectionBehavior, NSWindowStyleMask,
    };

    let Ok(ptr) = win.ns_window() else {
        return;
    };
    if ptr.is_null() {
        return;
    }
    // SAFETY: Caller runs on the main thread for a live WebviewWindow.
    // Switching to our NSPanel subclass (same instance size as NSWindow) and setting
    // AppKit's panel flags + NonactivatingPanel style mask keeps clicks from activating
    // the main desktop window. Skip object_setClass if a KVO subclass is active so we
    // never tear off NSKVONotifying_* while observers remain registered.
    unsafe {
        let obj = ptr as *mut AnyObject;
        if let Some(panel_cls) = macos_capsule_panel_class() {
            let mut is_panel: bool = msg_send![obj, isKindOfClass: panel_cls];
            if !is_panel {
                let cur_cls = object_getClass(obj);
                let is_kvo = !cur_cls.is_null()
                    && std::ffi::CStr::from_ptr(class_getName(cur_cls))
                        .to_str()
                        .is_ok_and(|name| name.starts_with("NSKVONotifying_"));
                if !is_kvo {
                    let _ = object_setClass(obj, panel_cls);
                    is_panel = msg_send![obj, isKindOfClass: panel_cls];
                }
            }
            if is_panel {
                let _: () = msg_send![obj, setFloatingPanel: true];
                let _: () = msg_send![obj, setBecomesKeyOnlyIfNeeded: true];
                let _: () = msg_send![obj, setWorksWhenModal: true];
            }
        }
        let ns_win: &NSWindow = &*(ptr as *const NSWindow);
        ns_win.setStyleMask(ns_win.styleMask() | NSWindowStyleMask::NonactivatingPanel);
        ns_win.setLevel(NSFloatingWindowLevel);
        ns_win.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::FullScreenAuxiliary
                | NSWindowCollectionBehavior::IgnoresCycle,
        );
        ns_win.setHidesOnDeactivate(false);
        ns_win.setAcceptsMouseMovedEvents(true);
    }
}

#[cfg(target_os = "macos")]
pub fn apply_macos_capsule_behavior(win: &WebviewWindow) {
    use objc2::msg_send;
    use objc2::runtime::AnyClass;

    // SAFETY: `[NSThread isMainThread]` is a thread-safe class query returning BOOL.
    let is_main = unsafe {
        AnyClass::get(c"NSThread")
            .map(|cls| {
                let res: bool = msg_send![cls, isMainThread];
                res
            })
            .unwrap_or(false)
    };
    if is_main {
        apply_macos_capsule_behavior_now(win);
        return;
    }
    let win_c = win.clone();
    let _ = win.run_on_main_thread(move || {
        apply_macos_capsule_behavior_now(&win_c);
    });
}

#[cfg(not(target_os = "macos"))]
pub fn apply_macos_capsule_behavior(_win: &WebviewWindow) {}

/// 以非激活方式把悬浮窗口提到最前（macOS 调用 `orderFrontRegardless`，避免激活整个 App 拉起主窗口）。
#[cfg(target_os = "macos")]
fn show_capsule_window_nonactivating(win: &WebviewWindow) {
    use objc2_app_kit::NSWindow;

    let Ok(ptr) = win.ns_window() else {
        let _ = win.show();
        return;
    };
    if ptr.is_null() {
        let _ = win.show();
        return;
    }
    // SAFETY: Caller runs on the main thread for a live WebviewWindow.
    unsafe {
        let ns_win: &NSWindow = &*(ptr as *const NSWindow);
        ns_win.orderFrontRegardless();
    }
}

#[cfg(not(target_os = "macos"))]
fn show_capsule_window_nonactivating(win: &WebviewWindow) {
    let _ = win.show();
}

#[cfg(target_os = "macos")]
#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGEventSourceCounterForEventType(state_id: i32, event_type: u32) -> u32;
}

#[cfg(target_os = "macos")]
fn macos_global_mouse_down_counts() -> (u32, u32) {
    const COMBINED_SESSION_STATE: i32 = 0;
    const LEFT_MOUSE_DOWN: u32 = 1;
    const RIGHT_MOUSE_DOWN: u32 = 3;
    // SAFETY: CoreGraphics thread-safe read-only query of global session event counters.
    unsafe {
        (
            CGEventSourceCounterForEventType(COMBINED_SESSION_STATE, LEFT_MOUSE_DOWN),
            CGEventSourceCounterForEventType(COMBINED_SESSION_STATE, RIGHT_MOUSE_DOWN),
        )
    }
}

/// macOS 非激活面板不会触发 `Focused(false)`；仅在「展开且未固定」期间使用 CoreGraphics
/// 单调事件计数器每 30ms 检查一次全局左/右键计数（无需辅助功能权限，触控板轻点也不漏检），
/// 检测到窗口外部按下时自动收起，收起态或固定态立即退出（零常驻开销）。
#[cfg(target_os = "macos")]
fn start_macos_outside_click_watcher(app: &AppHandle, gen: u64) {
    use objc2::msg_send;
    use objc2::runtime::AnyClass;
    use objc2_app_kit::NSWindow;
    use objc2_foundation::NSPoint;

    let Some(state) = app.try_state::<AppState>() else {
        return;
    };
    let close_gen_ref = std::sync::Arc::clone(&state.capsule_close_gen);
    let mode_ref = std::sync::Arc::clone(&state.capsule_mode);
    let pinned_ref = std::sync::Arc::clone(&state.capsule_pinned);
    let suppress_ref = std::sync::Arc::clone(&state.capsule_blur_suppress_until_ms);
    let app_bg = app.clone();

    tauri::async_runtime::spawn(async move {
        let (mut last_left, mut last_right) = macos_global_mouse_down_counts();
        loop {
            tokio::time::sleep(Duration::from_millis(30)).await;
            if close_gen_ref.load(Ordering::SeqCst) != gen
                || mode_ref.load(Ordering::SeqCst) != MODE_EXPANDED
                || pinned_ref.load(Ordering::SeqCst)
            {
                break;
            }
            let (cur_left, cur_right) = macos_global_mouse_down_counts();
            if now_ms() < suppress_ref.load(Ordering::SeqCst) {
                last_left = cur_left;
                last_right = cur_right;
                continue;
            }
            let clicked = cur_left != last_left || cur_right != last_right;
            last_left = cur_left;
            last_right = cur_right;
            if !clicked {
                continue;
            }
            let app_c = app_bg.clone();
            let _ = app_bg.run_on_main_thread(move || {
                let Some(st) = app_c.try_state::<AppState>() else {
                    return;
                };
                if st.capsule_close_gen.load(Ordering::SeqCst) != gen
                    || st.capsule_mode.load(Ordering::SeqCst) != MODE_EXPANDED
                    || st.capsule_pinned.load(Ordering::SeqCst)
                {
                    return;
                }
                // 防止用户在抽屉内部按下按钮后迅速移开鼠标，30ms 延迟采样误判为外部点击。
                if now_ms().saturating_sub(LAST_PANEL_MOUSEDOWN_MS.load(Ordering::SeqCst)) < 150 {
                    return;
                }
                let Some(drawer) = app_c.get_webview_window(CAPSULE_DRAWER_LABEL) else {
                    return;
                };
                let Ok(ptr) = drawer.ns_window() else {
                    return;
                };
                if ptr.is_null() {
                    return;
                }
                // SAFETY: Main thread access to live NSWindow frame and `[NSEvent mouseLocation]`.
                let outside = unsafe {
                    let Some(ev_cls) = AnyClass::get(c"NSEvent") else {
                        return;
                    };
                    let pt: NSPoint = msg_send![ev_cls, mouseLocation];
                    let ns_win: &NSWindow = &*(ptr as *const NSWindow);
                    let frame = ns_win.frame();
                    !point_in_rect(
                        pt.x,
                        pt.y,
                        frame.origin.x,
                        frame.origin.y,
                        frame.size.width,
                        frame.size.height,
                    )
                };
                if outside {
                    collapse_if_expanded(&app_c);
                }
            });
        }
    });
}

#[cfg(target_os = "macos")]
fn macos_drawer_slide_offset(side: u8) -> f64 {
    if side == DOCK_SIDE_LEFT {
        -MACOS_DRAWER_SLIDE_PT
    } else {
        MACOS_DRAWER_SLIDE_PT
    }
}

#[cfg(target_os = "macos")]
fn macos_prepare_drawer_open(
    app: &AppHandle,
    win: &WebviewWindow,
    target_pos: Option<(i32, i32)>,
    area: Option<&WorkArea>,
    scale: f64,
    side: u8,
) -> Option<objc2_foundation::NSRect> {
    use objc2_app_kit::NSWindow;

    let ptr = win.ns_window().ok()?;
    if ptr.is_null() {
        return None;
    }
    // AppKit 全局坐标系原点在主屏左下角（单位 pt），与 tao 的物理坐标转换需使用主屏逻辑高度；
    // 若 primary_monitor() 暂不可用，则退回目标显示器工作区的逻辑高度避免沿用过期帧。
    let ref_h_pt = app
        .primary_monitor()
        .ok()
        .flatten()
        .map(|m| m.size().height as f64 / m.scale_factor().max(0.5))
        .or_else(|| area.map(|a| (a.y + a.height) / a.scale_factor.max(0.5)));
    // SAFETY: Caller runs on the main thread for a live WebviewWindow.
    unsafe {
        let ns_win: &NSWindow = &*(ptr as *const NSWindow);
        let mut end_frame = ns_win.frame();
        if let (Some((tx, ty)), Some(ph)) = (target_pos, ref_h_pt) {
            let s = scale.max(0.5);
            end_frame.origin.x = tx as f64 / s;
            end_frame.origin.y = ph - (ty as f64 / s) - end_frame.size.height;
        }
        let mut start_frame = end_frame;
        start_frame.origin.x += macos_drawer_slide_offset(side);
        ns_win.setAlphaValue(0.0);
        ns_win.setFrame_display(start_frame, false);
        Some(end_frame)
    }
}

#[cfg(target_os = "macos")]
fn macos_run_window_animation(
    win: &WebviewWindow,
    target_frame: objc2_foundation::NSRect,
    target_alpha: f64,
    duration_secs: f64,
    control_points: (f32, f32, f32, f32),
) {
    use objc2::msg_send;
    use objc2::runtime::{AnyClass, AnyObject, MessageReceiver, Sel};
    use objc2_app_kit::NSWindow;

    let Ok(ptr) = win.ns_window() else {
        return;
    };
    if ptr.is_null() {
        return;
    }
    let Some(ctx_cls) = AnyClass::get(c"NSAnimationContext") else {
        // SAFETY: Caller runs on the main thread for a live WebviewWindow.
        unsafe {
            let ns_win: &NSWindow = &*(ptr as *const NSWindow);
            ns_win.setFrame_display(target_frame, false);
            ns_win.setAlphaValue(target_alpha);
        }
        return;
    };
    // SAFETY: Caller runs on the main thread; NSAnimationContext / CAMediaTimingFunction / animator
    // selectors match AppKit's Objective-C signatures.
    unsafe {
        let ns_win: &NSWindow = &*(ptr as *const NSWindow);
        let _: () = msg_send![ctx_cls, beginGrouping];
        let ctx: *mut AnyObject = msg_send![ctx_cls, currentContext];
        if !ctx.is_null() {
            let _: () = msg_send![ctx, setDuration: duration_secs];
            let _: () = msg_send![ctx, setAllowsImplicitAnimation: true];
            if let Some(tf_cls) = AnyClass::get(c"CAMediaTimingFunction") {
                let sel = Sel::register(c"functionWithControlPoints::::");
                let tf: *mut AnyObject = tf_cls.send_message(sel, control_points);
                if !tf.is_null() {
                    let _: () = msg_send![ctx, setTimingFunction: tf];
                }
            }
        }
        let animator: *mut AnyObject = msg_send![ns_win, animator];
        if !animator.is_null() {
            let _: () = msg_send![animator, setAlphaValue: target_alpha];
            let _: () = msg_send![animator, setFrame: target_frame, display: false];
        } else {
            ns_win.setFrame_display(target_frame, false);
            ns_win.setAlphaValue(target_alpha);
        }
        let _: () = msg_send![ctx_cls, endGrouping];
    }
}

#[cfg(target_os = "macos")]
fn macos_animate_drawer_close(win: &WebviewWindow, side: u8) -> Option<objc2_foundation::NSRect> {
    use objc2_app_kit::NSWindow;

    let ptr = win.ns_window().ok()?;
    if ptr.is_null() {
        return None;
    }
    // SAFETY: Caller runs on the main thread for a live WebviewWindow.
    let (pre_close_frame, end_frame) = unsafe {
        let ns_win: &NSWindow = &*(ptr as *const NSWindow);
        let orig = ns_win.frame();
        let mut end = orig;
        end.origin.x += macos_drawer_slide_offset(side);
        (orig, end)
    };
    macos_run_window_animation(
        win,
        end_frame,
        0.0,
        MACOS_DRAWER_CLOSE_MS / 1000.0,
        (0.4_f32, 0.0_f32, 0.2_f32, 1.0_f32),
    );
    Some(pre_close_frame)
}

#[cfg(target_os = "macos")]
fn macos_reset_drawer_state(
    win: &WebviewWindow,
    alpha: f64,
    restore_frame: Option<objc2_foundation::NSRect>,
) {
    use objc2_app_kit::NSWindow;

    let Ok(ptr) = win.ns_window() else {
        return;
    };
    if ptr.is_null() {
        return;
    }
    // SAFETY: Caller runs on the main thread for a live WebviewWindow.
    unsafe {
        let ns_win: &NSWindow = &*(ptr as *const NSWindow);
        if let Some(frame) = restore_frame {
            ns_win.setFrame_display(frame, false);
        }
        ns_win.setAlphaValue(alpha);
    }
}

#[cfg(target_os = "macos")]
fn macos_reset_drawer_alpha(win: &WebviewWindow, alpha: f64) {
    macos_reset_drawer_state(win, alpha, None);
}

#[cfg(target_os = "macos")]
fn macos_animate_handle_snap(
    app: &AppHandle,
    win: &WebviewWindow,
    target_pos: (i32, i32),
    area: Option<&WorkArea>,
    scale: f64,
) {
    use objc2_app_kit::NSWindow;

    let Ok(ptr) = win.ns_window() else {
        let _ = win.set_position(Position::Physical(PhysicalPosition::new(
            target_pos.0,
            target_pos.1,
        )));
        return;
    };
    if ptr.is_null() {
        return;
    }
    let ref_h_pt = app
        .primary_monitor()
        .ok()
        .flatten()
        .map(|m| m.size().height as f64 / m.scale_factor().max(0.5))
        .or_else(|| area.map(|a| (a.y + a.height) / a.scale_factor.max(0.5)));
    let Some(ph) = ref_h_pt else {
        let _ = win.set_position(Position::Physical(PhysicalPosition::new(
            target_pos.0,
            target_pos.1,
        )));
        return;
    };
    // SAFETY: Caller runs on the main thread for a live WebviewWindow.
    let target_frame = unsafe {
        let ns_win: &NSWindow = &*(ptr as *const NSWindow);
        let mut frame = ns_win.frame();
        let s = scale.max(0.5);
        frame.origin.x = target_pos.0 as f64 / s;
        frame.origin.y = ph - (target_pos.1 as f64 / s) - frame.size.height;
        frame
    };
    macos_run_window_animation(
        win,
        target_frame,
        1.0,
        MACOS_HANDLE_SNAP_MS / 1000.0,
        (0.22_f32, 1.0_f32, 0.36_f32, 1.0_f32),
    );
}

fn find_monitor_area_for_window(app: &AppHandle, win: &WebviewWindow) -> Option<WorkArea> {
    if let Ok(Some(m)) = win.current_monitor() {
        return Some(WorkArea::from_monitor(&m));
    }
    if let Ok(Some(m)) = app.primary_monitor() {
        return Some(WorkArea::from_monitor(&m));
    }
    None
}

fn suppress_capsule_blur_and_save(app: &AppHandle, ms: u64) {
    if let Some(state) = app.try_state::<AppState>() {
        // 单调递增取最大值，防止短窗口覆盖缩短正在进行的长保护窗（如展开动画期间被 fit_drawer_height 截短）。
        state
            .capsule_blur_suppress_until_ms
            .fetch_max(now_ms().saturating_add(ms), Ordering::SeqCst);
    }
}

pub fn dock_side_mode_str(side: u8) -> &'static str {
    if side == DOCK_SIDE_LEFT {
        "docked_left"
    } else {
        "docked_right"
    }
}

pub fn dock_side_mode_code(side: u8) -> u8 {
    if side == DOCK_SIDE_LEFT {
        MODE_DOCKED_LEFT
    } else {
        MODE_DOCKED_RIGHT
    }
}

/// 判断窗口中心靠近显示器哪一侧水平边缘。
pub fn nearest_dock_side(x: f64, win_w: f64, area: &WorkArea) -> u8 {
    if x + win_w / 2.0 < area.x + area.width / 2.0 {
        DOCK_SIDE_LEFT
    } else {
        DOCK_SIDE_RIGHT
    }
}

/// 计算贴边把手位置（紧贴屏幕左或右边缘，垂直方向居中对齐 `center_y` 或默认 42% 高度）。
pub fn compute_docked_position(
    area: &WorkArea,
    center_y: Option<f64>,
    win_w_px: f64,
    win_h_px: f64,
    side: u8,
) -> (i32, i32) {
    let margin = WORK_AREA_MARGIN_LOGICAL * area.scale_factor;
    let max_y = (area.y + area.height - win_h_px - margin).max(area.y + margin);
    let default_cy = area.y + area.height * DEFAULT_DOCK_Y_RATIO;
    let cy = center_y.unwrap_or(default_cy);
    let y = (cy - win_h_px / 2.0).clamp(area.y + margin, max_y);
    let x = if side == DOCK_SIDE_LEFT {
        area.x
    } else {
        area.x + area.width - win_w_px
    };
    (x.round() as i32, y.round() as i32)
}

/// 计算从贴边把手一步展开后的驾驶舱抽屉位置（贴靠记住的边缘并留出 8px 逻辑边距）。
pub fn compute_expanded_drawer_position(
    area: &WorkArea,
    anchor_center_y: f64,
    next_w_px: f64,
    next_h_px: f64,
    side: u8,
) -> (i32, i32) {
    let margin = WORK_AREA_MARGIN_LOGICAL * area.scale_factor;
    let raw_x = if side == DOCK_SIDE_LEFT {
        area.x + margin
    } else {
        area.x + area.width - next_w_px - margin
    };
    let raw_y = anchor_center_y - next_h_px / 2.0;
    clamp_position_in_area(area, raw_x, raw_y, next_w_px, next_h_px)
}

/// 计算启动时贴边把手的初始位置：若保存坐标落在在线显示器内则沿用其 `y`，否则回落主屏 42% 高度。
pub fn resolve_initial_docked_position(
    saved: Option<&CapsuleWindowPos>,
    win_w_logical: f64,
    win_h_logical: f64,
    side: u8,
    monitors: &[WorkArea],
    primary: Option<&WorkArea>,
) -> (i32, i32) {
    let fallback_area = primary.or_else(|| monitors.first());
    let Some(default_area) = fallback_area else {
        return saved.map(|p| (p.x, p.y)).unwrap_or((100, 100));
    };

    if let Some(pos) = saved {
        let matched_area = pos
            .monitor_name
            .as_deref()
            .and_then(|saved_name| {
                monitors
                    .iter()
                    .find(|m| m.name.as_deref() == Some(saved_name))
                    .filter(|m| m.contains_point(pos.x as f64, pos.y as f64))
            })
            .or_else(|| {
                monitors
                    .iter()
                    .find(|m| m.contains_point(pos.x as f64, pos.y as f64))
            });
        if let Some(area) = matched_area {
            let w = win_w_logical * area.scale_factor;
            let h = win_h_logical * area.scale_factor;
            return compute_docked_position(area, Some(pos.y as f64 + h / 2.0), w, h, side);
        }
    }

    let w = win_w_logical * default_area.scale_factor;
    let h = win_h_logical * default_area.scale_factor;
    compute_docked_position(default_area, None, w, h, side)
}

fn current_capsule_mode(app: &AppHandle) -> u8 {
    app.try_state::<AppState>()
        .map(|s| s.capsule_mode.load(Ordering::SeqCst))
        .unwrap_or_else(|| dock_side_mode_code(current_dock_side(app)))
}

fn current_dock_side(app: &AppHandle) -> u8 {
    app.try_state::<AppState>()
        .map(|s| s.capsule_dock_side.load(Ordering::SeqCst))
        .unwrap_or(DOCK_SIDE_RIGHT)
}

fn set_capsule_mode_flag(app: &AppHandle, code: u8) {
    if let Some(state) = app.try_state::<AppState>() {
        state.capsule_mode.store(code, Ordering::SeqCst);
    }
}

fn set_dock_side_flag(app: &AppHandle, side: u8) {
    if let Some(state) = app.try_state::<AppState>() {
        state.capsule_dock_side.store(side, Ordering::SeqCst);
    }
}

fn bump_close_gen(app: &AppHandle) -> u64 {
    app.try_state::<AppState>()
        .map(|s| {
            s.capsule_close_gen
                .fetch_add(1, Ordering::SeqCst)
                .saturating_add(1)
        })
        .unwrap_or(0)
}

fn cached_exclude_capture(app: &AppHandle) -> bool {
    app.try_state::<AppState>()
        .map(|s| s.capsule_exclude_capture.load(Ordering::SeqCst))
        .unwrap_or(false)
}

fn set_cached_exclude_capture(app: &AppHandle, exclude: bool) {
    if let Some(state) = app.try_state::<AppState>() {
        state
            .capsule_exclude_capture
            .store(exclude, Ordering::SeqCst);
    }
}

fn is_capsule_pinned(app: &AppHandle) -> bool {
    app.try_state::<AppState>()
        .map(|s| s.capsule_pinned.load(Ordering::SeqCst))
        .unwrap_or(false)
}

fn set_capsule_pinned_flag(app: &AppHandle, pinned: bool) {
    if let Some(state) = app.try_state::<AppState>() {
        state.capsule_pinned.store(pinned, Ordering::SeqCst);
    }
}

fn persist_capsule_pinned_and_emit(app: &AppHandle, pinned: bool) {
    let Some(state) = app.try_state::<AppState>() else {
        return;
    };
    let db = std::sync::Arc::clone(&state.db);
    let app_c = app.clone();
    tauri::async_runtime::spawn(async move {
        if let Ok(updated) = crate::storage::db_call(&db, move |db| {
            let mut out = AppSettingsDto::default();
            db.update_json_setting(SETTINGS_KEY, |raw| {
                let mut settings = raw
                    .and_then(|j| serde_json::from_str::<AppSettingsDto>(j).ok())
                    .unwrap_or_default();
                settings.capsule_pinned = pinned;
                out = settings.clone();
                Ok(Some(serde_json::to_string(&settings)?))
            })?;
            Ok::<_, crate::storage::StorageError>(out)
        })
        .await
        {
            let _ = app_c.emit("qwitch://settings-updated", &updated);
        }
    });
}

/// 同步固定置顶状态；取消固定时按抽屉当前水平位置记忆最近侧边，开启固定时记录自由坐标。
pub fn apply_capsule_pinned(app: &AppHandle, pinned: bool) {
    set_capsule_pinned_flag(app, pinned);
    let Some(drawer) = app.get_webview_window(CAPSULE_DRAWER_LABEL) else {
        return;
    };
    let Some(area) = find_monitor_area_for_window(app, &drawer) else {
        return;
    };
    if pinned {
        if let Ok(pos) = drawer.outer_position() {
            persist_capsule_dock_state(app, pos.x, pos.y, None, area.name);
        }
    } else if current_capsule_mode(app) == MODE_EXPANDED {
        let cur_x = drawer.outer_position().map(|p| p.x as f64).unwrap_or(0.0);
        let cur_w = drawer
            .outer_size()
            .map(|s| s.width as f64)
            .unwrap_or(EXPANDED_W * area.scale_factor);
        let side = nearest_dock_side(cur_x, cur_w, &area);
        set_dock_side_flag(app, side);
        #[cfg(target_os = "macos")]
        {
            // 取消固定瞬间给 200ms 抑制窗并递增代次，避免快速 Pin→Unpin 叠加多个外部点击监听。
            suppress_capsule_blur_and_save(app, 200);
            let gen = bump_close_gen(app);
            start_macos_outside_click_watcher(app, gen);
        }
    }
}

fn sync_window_common_props(win: &WebviewWindow, exclude_from_capture: bool) {
    let _ = win.set_content_protected(exclude_from_capture);
    let _ = win.set_always_on_top(true);
    let _ = win.set_visible_on_all_workspaces(true);
    let _ = win.set_skip_taskbar(true);
    apply_macos_capsule_behavior(win);
}

fn build_drawer_window(
    app: &AppHandle,
    exclude_from_capture: bool,
    side: u8,
    init_pos: Option<(i32, i32)>,
) -> Result<WebviewWindow, String> {
    let side_str = if side == DOCK_SIDE_LEFT {
        "left"
    } else {
        "right"
    };
    let url = if cfg!(target_os = "macos") {
        format!("{CAPSULE_URL}&role=drawer&side={side_str}&nativeAnim=1")
    } else {
        format!("{CAPSULE_URL}&role=drawer&side={side_str}")
    };
    let drawer = WebviewWindowBuilder::new(app, CAPSULE_DRAWER_LABEL, WebviewUrl::App(url.into()))
        .title("Qwitch Capsule Drawer")
        .inner_size(EXPANDED_W, EXPANDED_DEFAULT_H)
        .resizable(false)
        .decorations(false)
        .transparent(true)
        .shadow(false)
        .skip_taskbar(true)
        .always_on_top(true)
        .visible_on_all_workspaces(true)
        .focused(false)
        .visible(false)
        .build()
        .map_err(|e| format!("ERR_CAPSULE_CREATE_FAILED|{e}"))?;

    if let Some((dx, dy)) = init_pos {
        let _ = drawer.set_position(Position::Physical(PhysicalPosition::new(dx, dy)));
    }
    #[cfg(not(target_os = "macos"))]
    let _ = drawer.set_focusable(false);
    sync_window_common_props(&drawer, exclude_from_capture);
    Ok(drawer)
}

/// 按需创建并预热双窗口（`capsule` 把手窗 + `capsule-drawer` 抽屉窗）；若已存在则同步防护属性并按当前模式显示。
pub fn ensure_capsule_open(app: &AppHandle, settings: &AppSettingsDto) -> Result<(), String> {
    set_cached_exclude_capture(app, settings.capsule_exclude_from_capture);
    set_capsule_pinned_flag(app, settings.capsule_pinned);
    let existing_handle = app.get_webview_window(CAPSULE_LABEL);
    let existing_drawer = app.get_webview_window(CAPSULE_DRAWER_LABEL);

    if let Some(handle) = existing_handle {
        sync_window_common_props(&handle, settings.capsule_exclude_from_capture);
        let side = current_dock_side(app);
        let mode = if settings.capsule_pinned {
            set_capsule_mode_flag(app, MODE_EXPANDED);
            MODE_EXPANDED
        } else {
            current_capsule_mode(app)
        };
        let drawer = match existing_drawer {
            Some(d) => {
                sync_window_common_props(&d, settings.capsule_exclude_from_capture);
                d
            }
            None => {
                let init_pos = find_monitor_area_for_window(app, &handle).map(|area| {
                    let cur_y = handle.outer_position().map(|p| p.y as f64).unwrap_or(0.0);
                    let cur_h = handle
                        .outer_size()
                        .map(|s| s.height as f64)
                        .unwrap_or(DOCKED_H * area.scale_factor);
                    compute_expanded_drawer_position(
                        &area,
                        cur_y + cur_h / 2.0,
                        EXPANDED_W * area.scale_factor,
                        EXPANDED_DEFAULT_H * area.scale_factor,
                        side,
                    )
                });
                build_drawer_window(app, settings.capsule_exclude_from_capture, side, init_pos)?
            }
        };

        suppress_capsule_blur_and_save(app, RESIZE_SUPPRESS_MS);
        if mode == MODE_EXPANDED {
            #[cfg(target_os = "macos")]
            {
                macos_reset_drawer_alpha(&drawer, 1.0);
                show_capsule_window_nonactivating(&drawer);
                if !is_capsule_pinned(app) {
                    if let Some(state) = app.try_state::<AppState>() {
                        let gen = state.capsule_close_gen.load(Ordering::SeqCst);
                        start_macos_outside_click_watcher(app, gen);
                    }
                }
            }
            #[cfg(not(target_os = "macos"))]
            {
                let _ = drawer.set_focusable(true);
                let _ = drawer.show();
            }
            let _ = handle.hide();
            let _ = app.emit("capsule://mode", "expanded");
        } else {
            #[cfg(not(target_os = "macos"))]
            let _ = drawer.set_focusable(false);
            let _ = drawer.hide();
            #[cfg(target_os = "macos")]
            macos_reset_drawer_alpha(&drawer, 0.0);
            #[cfg(not(target_os = "macos"))]
            let _ = handle.set_focusable(false);
            show_capsule_window_nonactivating(&handle);
        }
        return Ok(());
    }

    let initial_side = match settings
        .capsule_position
        .as_ref()
        .and_then(|p| p.edge_docked.as_deref())
    {
        Some("left") => DOCK_SIDE_LEFT,
        _ => DOCK_SIDE_RIGHT,
    };
    let initial_mode = dock_side_mode_code(initial_side);
    let (init_w, init_h) = (DOCKED_W, DOCKED_H);

    let url = format!(
        "{CAPSULE_URL}&role=handle&mode={}",
        mode_str_from_code(initial_mode)
    );
    let handle = WebviewWindowBuilder::new(app, CAPSULE_LABEL, WebviewUrl::App(url.into()))
        .title("Qwitch Capsule")
        .inner_size(init_w, init_h)
        .resizable(false)
        .decorations(false)
        .transparent(true)
        .shadow(false)
        .skip_taskbar(true)
        .always_on_top(true)
        .visible_on_all_workspaces(true)
        .focused(false)
        .visible(false)
        .build()
        .map_err(|e| format!("ERR_CAPSULE_CREATE_FAILED|{e}"))?;

    let monitors: Vec<WorkArea> = handle
        .available_monitors()
        .unwrap_or_default()
        .iter()
        .map(WorkArea::from_monitor)
        .collect();
    let primary = app
        .primary_monitor()
        .ok()
        .flatten()
        .map(|m| WorkArea::from_monitor(&m));

    let (x, y) = resolve_initial_docked_position(
        settings.capsule_position.as_ref(),
        init_w,
        init_h,
        initial_side,
        &monitors,
        primary.as_ref(),
    );

    set_dock_side_flag(app, initial_side);
    set_capsule_mode_flag(app, initial_mode);
    suppress_capsule_blur_and_save(app, RESIZE_SUPPRESS_MS);
    let _ = handle.set_position(Position::Physical(PhysicalPosition::new(x, y)));
    #[cfg(not(target_os = "macos"))]
    let _ = handle.set_focusable(false);
    sync_window_common_props(&handle, settings.capsule_exclude_from_capture);

    let drawer_init_pos = if settings.capsule_pinned
        && settings
            .capsule_position
            .as_ref()
            .is_some_and(|p| p.edge_docked.is_none())
    {
        Some(clamp_or_reset_position(
            settings.capsule_position.as_ref(),
            EXPANDED_W,
            EXPANDED_DEFAULT_H,
            &monitors,
            primary.as_ref(),
        ))
    } else {
        find_monitor_area_for_window(app, &handle).map(|area| {
            let anchor_cy = y as f64 + (init_h * area.scale_factor) / 2.0;
            compute_expanded_drawer_position(
                &area,
                anchor_cy,
                EXPANDED_W * area.scale_factor,
                EXPANDED_DEFAULT_H * area.scale_factor,
                initial_side,
            )
        })
    };
    let drawer = if let Some(drawer) = existing_drawer {
        if let Some((dx, dy)) = drawer_init_pos {
            let _ = drawer.set_position(Position::Physical(PhysicalPosition::new(dx, dy)));
        }
        #[cfg(not(target_os = "macos"))]
        let _ = drawer.set_focusable(false);
        let _ = drawer.hide();
        sync_window_common_props(&drawer, settings.capsule_exclude_from_capture);
        drawer
    } else {
        build_drawer_window(
            app,
            settings.capsule_exclude_from_capture,
            initial_side,
            drawer_init_pos,
        )?
    };

    if settings.capsule_pinned {
        set_capsule_mode_flag(app, MODE_EXPANDED);
        #[cfg(target_os = "macos")]
        {
            macos_reset_drawer_alpha(&drawer, 1.0);
            show_capsule_window_nonactivating(&drawer);
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = drawer.set_focusable(true);
            let _ = drawer.show();
        }
        let _ = app.emit("capsule://mode", "expanded");
    } else {
        show_capsule_window_nonactivating(&handle);
        let _ = app.emit("capsule://mode", mode_str_from_code(initial_mode));
    }
    Ok(())
}

/// 销毁悬浮胶囊双窗口以彻底释放 WebView 内存。
pub fn destroy_capsule(app: &AppHandle) {
    bump_close_gen(app);
    if let Some(drawer) = app.get_webview_window(CAPSULE_DRAWER_LABEL) {
        let _ = drawer.destroy();
    }
    if let Some(handle) = app.get_webview_window(CAPSULE_LABEL) {
        let _ = handle.destroy();
    }
    set_capsule_mode_flag(app, dock_side_mode_code(current_dock_side(app)));
}

/// 隐藏悬浮胶囊双窗口（会议/演示场景一键隐藏，不改动启用开关）。
pub fn hide_capsule(app: &AppHandle) {
    bump_close_gen(app);
    if let Some(drawer) = app.get_webview_window(CAPSULE_DRAWER_LABEL) {
        let _ = drawer.hide();
        #[cfg(not(target_os = "macos"))]
        let _ = drawer.set_focusable(false);
        #[cfg(target_os = "macos")]
        macos_reset_drawer_alpha(&drawer, 0.0);
    }
    if let Some(handle) = app.get_webview_window(CAPSULE_LABEL) {
        let _ = handle.hide();
    }
    // 固定置顶态下临时隐藏不重置 capsule_mode，确保托盘恢复后直接回到置顶抽屉。
    if !is_capsule_pinned(app) {
        set_capsule_mode_flag(app, dock_side_mode_code(current_dock_side(app)));
    }
}

/// 切换悬浮胶囊显示状态；返回切换后是否可见。
pub fn toggle_capsule_visible(app: &AppHandle, settings: &AppSettingsDto) -> Result<bool, String> {
    let handle_vis = app
        .get_webview_window(CAPSULE_LABEL)
        .and_then(|w| w.is_visible().ok())
        .unwrap_or(false);
    let drawer_vis = app
        .get_webview_window(CAPSULE_DRAWER_LABEL)
        .and_then(|w| w.is_visible().ok())
        .unwrap_or(false);
    if handle_vis || drawer_vis {
        hide_capsule(app);
        return Ok(false);
    }
    ensure_capsule_open(app, settings)?;
    Ok(true)
}

/// 动态更新双窗口防截屏保护标记（无需重建窗口）。
pub fn apply_capsule_content_protection(app: &AppHandle, exclude: bool) {
    set_cached_exclude_capture(app, exclude);
    if let Some(handle) = app.get_webview_window(CAPSULE_LABEL) {
        let _ = handle.set_content_protected(exclude);
    }
    if let Some(drawer) = app.get_webview_window(CAPSULE_DRAWER_LABEL) {
        let _ = drawer.set_content_protected(exclude);
    }
}

/// 计算展开态按内容高度贴合后的抽屉位置：锁住当前顶部坐标 `(cur_x, cur_y)`，
/// 仅在底部将超出显示器工作区时向上钳制。
pub fn compute_fitted_drawer_position(
    cur_x: f64,
    cur_y: f64,
    win_w_px: f64,
    new_h_px: f64,
    area: &WorkArea,
) -> (i32, i32) {
    clamp_position_in_area(area, cur_x, cur_y, win_w_px, new_h_px)
}

fn fit_drawer_height(app: &AppHandle, height_logical: f64) {
    if current_capsule_mode(app) != MODE_EXPANDED || !height_logical.is_finite() {
        return;
    }
    let Some(drawer) = app.get_webview_window(CAPSULE_DRAWER_LABEL) else {
        return;
    };
    let target_h = height_logical
        .clamp(EXPANDED_FIT_MIN_H, EXPANDED_MAX_H)
        .round();
    let area = find_monitor_area_for_window(app, &drawer);
    let scale = area
        .as_ref()
        .map(|a| a.scale_factor)
        .or_else(|| drawer.scale_factor().ok())
        .unwrap_or(1.0)
        .max(0.5);
    let cur_h_logical = drawer
        .outer_size()
        .map(|s| s.height as f64 / scale)
        .unwrap_or(EXPANDED_DEFAULT_H);
    if (target_h - cur_h_logical).abs() < 1.5 {
        return;
    }

    suppress_capsule_blur_and_save(app, 120);
    let (cur_x, cur_y) = drawer
        .outer_position()
        .map(|p| (p.x as f64, p.y as f64))
        .unwrap_or((0.0, 0.0));
    let new_w_px = EXPANDED_W * scale;
    let new_h_px = target_h * scale;
    let target_pos = area
        .as_ref()
        .map(|a| compute_fitted_drawer_position(cur_x, cur_y, new_w_px, new_h_px, a));

    #[cfg(target_os = "macos")]
    {
        use objc2_app_kit::NSWindow;

        let Ok(ptr) = drawer.ns_window() else {
            return;
        };
        if ptr.is_null() {
            return;
        }
        let ref_h_pt = app
            .primary_monitor()
            .ok()
            .flatten()
            .map(|m| m.size().height as f64 / m.scale_factor().max(0.5))
            .or_else(|| {
                area.as_ref()
                    .map(|a| (a.y + a.height) / a.scale_factor.max(0.5))
            });
        // SAFETY: `capsule_set_mode` dispatches onto the main thread for a live WebviewWindow.
        unsafe {
            let ns_win: &NSWindow = &*(ptr as *const NSWindow);
            let mut frame = ns_win.frame();
            let old_top = frame.origin.y + frame.size.height;
            frame.size.width = EXPANDED_W;
            frame.size.height = target_h;
            // 仅调整高度与垂直坐标，绝不覆写 origin.x，避免打断或偏移正在进行的水平滑入动画。
            if let (Some((_, ty)), Some(ph)) = (target_pos, ref_h_pt) {
                frame.origin.y = ph - (ty as f64 / scale) - target_h;
            } else {
                frame.origin.y = old_top - target_h;
            }
            ns_win.setFrame_display(frame, true);
        }
    }

    #[cfg(not(target_os = "macos"))]
    {
        let _ = drawer.set_size(tauri::Size::Logical(tauri::LogicalSize::new(
            EXPANDED_W, target_h,
        )));
        if let Some((tx, ty)) = target_pos {
            if (ty as f64 - cur_y).abs() >= 1.0 || (tx as f64 - cur_x).abs() >= 1.0 {
                let _ = drawer.set_position(Position::Physical(PhysicalPosition::new(tx, ty)));
            }
        }
    }
}

/// 切换胶囊窗口形态：`docked_left` | `docked_right` | `expanded`（`collapsed` 映射为当前记忆侧贴边）。
/// 展开/收起动画期间零 `set_size`；展开态内容高度变化时由 `expanded_height` 贴身同步抽屉高度。
pub fn set_capsule_mode(
    app: &AppHandle,
    mode: &str,
    expanded_height: Option<f64>,
) -> Result<String, String> {
    let Some(raw_code) = mode_code_from_str(mode) else {
        return Err(format!("ERR_CAPSULE_INVALID_MODE|{mode}"));
    };
    let remembered_side = current_dock_side(app);
    let next_code = if raw_code == MODE_COLLAPSED {
        dock_side_mode_code(remembered_side)
    } else {
        raw_code
    };
    let next_side = match next_code {
        MODE_DOCKED_LEFT => DOCK_SIDE_LEFT,
        MODE_DOCKED_RIGHT => DOCK_SIDE_RIGHT,
        _ => remembered_side,
    };
    let Some(handle) = app.get_webview_window(CAPSULE_LABEL) else {
        if matches!(next_code, MODE_DOCKED_LEFT | MODE_DOCKED_RIGHT) {
            set_dock_side_flag(app, next_side);
        }
        return Ok(mode_str_from_code(next_code).to_string());
    };

    let prev_code = current_capsule_mode(app);
    if prev_code == MODE_EXPANDED && next_code == MODE_EXPANDED {
        if let Some(h) = expanded_height {
            fit_drawer_height(app, h);
        }
        return Ok("expanded".to_string());
    }

    // 仅在真正发生形态切换时递增代次，防止 fit_drawer_height 误杀 macOS 外部点击监听器。
    let _close_gen = bump_close_gen(app);
    suppress_capsule_blur_and_save(app, RESIZE_SUPPRESS_MS);
    if matches!(next_code, MODE_DOCKED_LEFT | MODE_DOCKED_RIGHT) {
        set_dock_side_flag(app, next_side);
    }
    set_capsule_mode_flag(app, next_code);

    if next_code == MODE_EXPANDED {
        let area = find_monitor_area_for_window(app, &handle);
        let scale = area
            .as_ref()
            .map(|a| a.scale_factor)
            .or_else(|| handle.scale_factor().ok())
            .unwrap_or(1.0)
            .max(0.5);
        let cur_y = handle.outer_position().map(|p| p.y as f64).unwrap_or(0.0);
        let cur_h = handle
            .outer_size()
            .map(|s| s.height as f64)
            .unwrap_or(DOCKED_H * scale);
        let anchor_center_y = cur_y + cur_h / 2.0;
        let existing_drawer = app.get_webview_window(CAPSULE_DRAWER_LABEL);
        let drawer_h_px = existing_drawer
            .as_ref()
            .and_then(|d| d.outer_size().ok())
            .map(|s| s.height as f64)
            .filter(|h| *h > 0.0)
            .unwrap_or(EXPANDED_DEFAULT_H * scale);
        let target_pos = area.as_ref().map(|a| {
            compute_expanded_drawer_position(
                a,
                anchor_center_y,
                EXPANDED_W * scale,
                drawer_h_px,
                next_side,
            )
        });

        let drawer = match existing_drawer {
            Some(d) => d,
            None => build_drawer_window(app, cached_exclude_capture(app), next_side, target_pos)?,
        };

        #[cfg(not(target_os = "macos"))]
        if let Some((tx, ty)) = target_pos {
            let _ = drawer.set_position(Position::Physical(PhysicalPosition::new(tx, ty)));
        }
        #[cfg(target_os = "macos")]
        let end_frame =
            macos_prepare_drawer_open(app, &drawer, target_pos, area.as_ref(), scale, next_side);
        #[cfg(target_os = "macos")]
        {
            show_capsule_window_nonactivating(&drawer);
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = drawer.set_focusable(true);
            let _ = drawer.show();
            let _ = drawer.set_focus();
        }
        let _ = handle.hide();
        #[cfg(target_os = "macos")]
        if let Some(frame) = end_frame {
            macos_run_window_animation(
                &drawer,
                frame,
                1.0,
                MACOS_DRAWER_OPEN_MS / 1000.0,
                (0.22_f32, 1.0_f32, 0.36_f32, 1.0_f32),
            );
        }
        #[cfg(target_os = "macos")]
        if !is_capsule_pinned(app) {
            start_macos_outside_click_watcher(app, _close_gen);
        }

        let mode_str = "expanded".to_string();
        let _ = app.emit("capsule://mode", &mode_str);
        return Ok(mode_str);
    }

    let existing_drawer = app.get_webview_window(CAPSULE_DRAWER_LABEL);
    let anchor_win = if prev_code == MODE_EXPANDED {
        existing_drawer.as_ref().unwrap_or(&handle)
    } else {
        &handle
    };
    let area = find_monitor_area_for_window(app, anchor_win);
    let scale = area
        .as_ref()
        .map(|a| a.scale_factor)
        .or_else(|| anchor_win.scale_factor().ok())
        .unwrap_or(1.0)
        .max(0.5);
    let cur_x = anchor_win
        .outer_position()
        .map(|p| p.x as f64)
        .unwrap_or(0.0);
    let cur_y = anchor_win
        .outer_position()
        .map(|p| p.y as f64)
        .unwrap_or(0.0);
    let cur_w = anchor_win
        .outer_size()
        .map(|s| s.width as f64)
        .unwrap_or(DOCKED_W * scale);
    let cur_h = anchor_win
        .outer_size()
        .map(|s| s.height as f64)
        .unwrap_or(DOCKED_H * scale);
    let anchor_center_y = cur_y + cur_h / 2.0;

    // 主动收起展开抽屉时，自动解除固定置顶并按抽屉当前水平位置就近吸附至左/右边缘。
    let effective_side = if prev_code == MODE_EXPANDED {
        if is_capsule_pinned(app) {
            set_capsule_pinned_flag(app, false);
            persist_capsule_pinned_and_emit(app, false);
        }
        area.as_ref()
            .map(|a| nearest_dock_side(cur_x, cur_w, a))
            .unwrap_or(next_side)
    } else {
        next_side
    };
    let effective_code = dock_side_mode_code(effective_side);
    set_dock_side_flag(app, effective_side);
    set_capsule_mode_flag(app, effective_code);

    let target_pos = area.as_ref().map(|a| {
        compute_docked_position(
            a,
            Some(anchor_center_y),
            DOCKED_W * scale,
            DOCKED_H * scale,
            effective_side,
        )
    });

    #[cfg(target_os = "macos")]
    if prev_code == MODE_EXPANDED {
        if let Some(drawer) = existing_drawer {
            let gen = _close_gen;
            let pre_close_frame = macos_animate_drawer_close(&drawer, effective_side);
            let app_bg = app.clone();
            let close_gen_ref = app
                .try_state::<AppState>()
                .map(|s| std::sync::Arc::clone(&s.capsule_close_gen));
            let monitor_name = area.as_ref().and_then(|a| a.name.clone());
            let mode_str = mode_str_from_code(effective_code).to_string();
            let mode_str_ret = mode_str.clone();
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(Duration::from_millis(
                    (MACOS_DRAWER_CLOSE_MS as u64).saturating_add(10),
                ))
                .await;
                if let Some(ref g) = close_gen_ref {
                    if g.load(Ordering::SeqCst) != gen {
                        return;
                    }
                }
                let app_c = app_bg.clone();
                let _ = app_bg.run_on_main_thread(move || {
                    let still_valid = app_c
                        .try_state::<AppState>()
                        .map(|s| s.capsule_close_gen.load(Ordering::SeqCst) == gen)
                        .unwrap_or(false);
                    if !still_valid {
                        return;
                    }
                    if let Some(d) = app_c.get_webview_window(CAPSULE_DRAWER_LABEL) {
                        let _ = d.hide();
                        #[cfg(not(target_os = "macos"))]
                        let _ = d.set_focusable(false);
                        macos_reset_drawer_state(&d, 0.0, pre_close_frame);
                    }
                    if let Some(h) = app_c.get_webview_window(CAPSULE_LABEL) {
                        let mut moved = false;
                        if let Some((tx, ty)) = target_pos {
                            let cur_pos = h.outer_position().ok().map(|p| (p.x, p.y));
                            if cur_pos != Some((tx, ty)) {
                                // 复位把手坐标前刷新抑制窗，避免延迟回调里的 Moved 事件再次触发吸附持久化。
                                suppress_capsule_blur_and_save(&app_c, RESIZE_SUPPRESS_MS);
                                let _ = h.set_position(Position::Physical(PhysicalPosition::new(
                                    tx, ty,
                                )));
                                moved = true;
                            }
                        }
                        #[cfg(not(target_os = "macos"))]
                        let _ = h.set_focusable(false);
                        show_capsule_window_nonactivating(&h);
                        if moved {
                            if let Some((tx, ty)) = target_pos {
                                persist_capsule_dock_state(
                                    &app_c,
                                    tx,
                                    ty,
                                    Some(if effective_side == DOCK_SIDE_LEFT {
                                        "left"
                                    } else {
                                        "right"
                                    }),
                                    monitor_name.clone(),
                                );
                            }
                        }
                    }
                    let _ = app_c.emit("capsule://mode", &mode_str);
                });
            });
            return Ok(mode_str_ret);
        }
    }

    if let Some(drawer) = existing_drawer {
        let _ = drawer.hide();
        #[cfg(not(target_os = "macos"))]
        let _ = drawer.set_focusable(false);
        #[cfg(target_os = "macos")]
        macos_reset_drawer_alpha(&drawer, 0.0);
    }
    if let Some((tx, ty)) = target_pos {
        let cur_pos = handle.outer_position().ok().map(|p| (p.x, p.y));
        if cur_pos != Some((tx, ty)) {
            // 磁吸滑回期间延长抑制窗，避免 220ms 动画产生的 Moved 事件二次触发吸附。
            suppress_capsule_blur_and_save(app, RESIZE_SUPPRESS_MS + 120);
            #[cfg(target_os = "macos")]
            macos_animate_handle_snap(app, &handle, (tx, ty), area.as_ref(), scale);
            #[cfg(not(target_os = "macos"))]
            let _ = handle.set_position(Position::Physical(PhysicalPosition::new(tx, ty)));
        }
    }
    #[cfg(not(target_os = "macos"))]
    let _ = handle.set_focusable(false);
    show_capsule_window_nonactivating(&handle);

    if let Some((tx, ty)) = target_pos {
        persist_capsule_dock_state(
            app,
            tx,
            ty,
            Some(if effective_side == DOCK_SIDE_LEFT {
                "left"
            } else {
                "right"
            }),
            area.as_ref().and_then(|a| a.name.clone()),
        );
    }

    let mode_str = mode_str_from_code(effective_code).to_string();
    let _ = app.emit("capsule://mode", &mode_str);
    Ok(mode_str)
}

/// 失焦时若处于展开态且未固定置顶、不在防抖抑制窗内，自动收起为最近侧贴边把手。
pub fn collapse_if_expanded(app: &AppHandle) {
    let Some(state) = app.try_state::<AppState>() else {
        return;
    };
    if state.capsule_pinned.load(Ordering::SeqCst) {
        return;
    }
    if state.capsule_mode.load(Ordering::SeqCst) != MODE_EXPANDED {
        return;
    }
    if now_ms() < state.capsule_blur_suppress_until_ms.load(Ordering::SeqCst) {
        return;
    }
    let side = state.capsule_dock_side.load(Ordering::SeqCst);
    #[cfg(target_os = "macos")]
    {
        let _ = set_capsule_mode(app, dock_side_mode_str(side), None);
    }
    #[cfg(not(target_os = "macos"))]
    {
        let gen = bump_close_gen(app);
        let _ = app.emit("capsule://drawer-closing", ());

        let app_bg = app.clone();
        let close_gen_ref = std::sync::Arc::clone(&state.capsule_close_gen);
        let mode_ref = std::sync::Arc::clone(&state.capsule_mode);
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(Duration::from_millis(DRAWER_CLOSE_ANIM_MS)).await;
            if close_gen_ref.load(Ordering::SeqCst) != gen {
                return;
            }
            if mode_ref.load(Ordering::SeqCst) != MODE_EXPANDED {
                return;
            }
            let app_c = app_bg.clone();
            let _ = app_bg.run_on_main_thread(move || {
                let still_same = app_c
                    .try_state::<AppState>()
                    .map(|s| {
                        s.capsule_close_gen.load(Ordering::SeqCst) == gen
                            && s.capsule_mode.load(Ordering::SeqCst) == MODE_EXPANDED
                    })
                    .unwrap_or(false);
                if still_same {
                    let _ = set_capsule_mode(&app_c, dock_side_mode_str(side), None);
                }
            });
        });
    }
}

fn persist_capsule_dock_state(
    app: &AppHandle,
    x: i32,
    y: i32,
    edge_docked: Option<&str>,
    monitor_name: Option<String>,
) {
    let Some(state) = app.try_state::<AppState>() else {
        return;
    };
    let db = std::sync::Arc::clone(&state.db);
    let edge = edge_docked.map(str::to_string);
    tauri::async_runtime::spawn(async move {
        let _ = crate::storage::db_call(&db, move |db| {
            db.update_json_setting(SETTINGS_KEY, move |raw| {
                let mut settings = raw
                    .and_then(|j| serde_json::from_str::<AppSettingsDto>(j).ok())
                    .unwrap_or_default();
                settings.capsule_position = Some(CapsuleWindowPos {
                    x,
                    y,
                    edge_docked: edge.clone(),
                    monitor_name: monitor_name.clone(),
                });
                Ok(Some(serde_json::to_string(&settings)?))
            })
        })
        .await;
    });
}

/// 防抖吸附与持久化拖拽后的贴边把手位置（500ms）；忽略缩放抑制窗与展开态的临时位移。
pub fn schedule_persist_capsule_position(app: &AppHandle, x: i32, y: i32) {
    let Some(state) = app.try_state::<AppState>() else {
        return;
    };
    let mode = state.capsule_mode.load(Ordering::SeqCst);
    if mode == MODE_EXPANDED {
        return;
    }
    if now_ms() < state.capsule_blur_suppress_until_ms.load(Ordering::SeqCst) {
        return;
    }
    let gen = state
        .capsule_pos_save_gen
        .fetch_add(1, Ordering::SeqCst)
        .saturating_add(1);
    let gen_ref = std::sync::Arc::clone(&state.capsule_pos_save_gen);
    let db = std::sync::Arc::clone(&state.db);
    let monitor_name = app
        .get_webview_window(CAPSULE_LABEL)
        .and_then(|w| w.current_monitor().ok().flatten())
        .and_then(|m| m.name().cloned());
    let fallback_side = state.capsule_dock_side.load(Ordering::SeqCst);

    let app_bg = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_millis(POS_SAVE_DEBOUNCE_MS)).await;
        if gen_ref.load(Ordering::SeqCst) != gen {
            return;
        }
        let app_c = app_bg.clone();
        let db_c = std::sync::Arc::clone(&db);
        let monitor_name_c = monitor_name.clone();
        let _ = app_bg.run_on_main_thread(move || {
            if let Some(state) = app_c.try_state::<AppState>() {
                if state.capsule_pos_save_gen.load(Ordering::SeqCst) != gen {
                    return;
                }
                if state.capsule_mode.load(Ordering::SeqCst) == MODE_EXPANDED {
                    return;
                }
                if now_ms() < state.capsule_blur_suppress_until_ms.load(Ordering::SeqCst) {
                    return;
                }
            }
            if let Some(win) = app_c.get_webview_window(CAPSULE_LABEL) {
                if let Some(area) = find_monitor_area_for_window(&app_c, &win) {
                    let win_w = win
                        .outer_size()
                        .map(|s| s.width as f64)
                        .unwrap_or(DOCKED_W * area.scale_factor);
                    let side = nearest_dock_side(x as f64, win_w, &area);
                    let _ = set_capsule_mode(&app_c, dock_side_mode_str(side), None);
                    return;
                }
            }
            let edge_docked = Some(
                if fallback_side == DOCK_SIDE_LEFT {
                    "left"
                } else {
                    "right"
                }
                .to_string(),
            );
            tauri::async_runtime::spawn(async move {
                let _ = crate::storage::db_call(&db_c, move |db| {
                    db.update_json_setting(SETTINGS_KEY, move |raw| {
                        let mut settings = raw
                            .and_then(|j| serde_json::from_str::<AppSettingsDto>(j).ok())
                            .unwrap_or_default();
                        settings.capsule_position = Some(CapsuleWindowPos {
                            x,
                            y,
                            edge_docked: edge_docked.clone(),
                            monitor_name: monitor_name_c.clone(),
                        });
                        Ok(Some(serde_json::to_string(&settings)?))
                    })
                })
                .await;
            });
        });
    });
}

/// 固定置顶态下拖动驾驶舱抽屉后防抖持久化自由坐标（500ms，不吸边）。
pub fn schedule_persist_drawer_position(app: &AppHandle, x: i32, y: i32) {
    let Some(state) = app.try_state::<AppState>() else {
        return;
    };
    if !state.capsule_pinned.load(Ordering::SeqCst) {
        return;
    }
    if state.capsule_mode.load(Ordering::SeqCst) != MODE_EXPANDED {
        return;
    }
    if now_ms() < state.capsule_blur_suppress_until_ms.load(Ordering::SeqCst) {
        return;
    }
    let gen = state
        .capsule_pos_save_gen
        .fetch_add(1, Ordering::SeqCst)
        .saturating_add(1);
    let gen_ref = std::sync::Arc::clone(&state.capsule_pos_save_gen);
    let db = std::sync::Arc::clone(&state.db);
    let app_bg = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_millis(500)).await;
        if gen_ref.load(Ordering::SeqCst) != gen {
            return;
        }
        let app_c = app_bg.clone();
        let db_c = std::sync::Arc::clone(&db);
        let _ = app_bg.run_on_main_thread(move || {
            let Some(state) = app_c.try_state::<AppState>() else {
                return;
            };
            if state.capsule_pos_save_gen.load(Ordering::SeqCst) != gen {
                return;
            }
            if !state.capsule_pinned.load(Ordering::SeqCst)
                || state.capsule_mode.load(Ordering::SeqCst) != MODE_EXPANDED
            {
                return;
            }
            let monitor_name = app_c
                .get_webview_window(CAPSULE_DRAWER_LABEL)
                .and_then(|w| w.current_monitor().ok().flatten())
                .and_then(|m| m.name().cloned());
            tauri::async_runtime::spawn(async move {
                let _ = crate::storage::db_call(&db_c, move |db| {
                    db.update_json_setting(SETTINGS_KEY, move |raw| {
                        let mut settings = raw
                            .and_then(|j| serde_json::from_str::<AppSettingsDto>(j).ok())
                            .unwrap_or_default();
                        settings.capsule_position = Some(CapsuleWindowPos {
                            x,
                            y,
                            edge_docked: None,
                            monitor_name: monitor_name.clone(),
                        });
                        Ok(Some(serde_json::to_string(&settings)?))
                    })
                })
                .await;
            });
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn area(name: &str, x: f64, y: f64, w: f64, h: f64, scale: f64) -> WorkArea {
        WorkArea {
            name: Some(name.to_string()),
            x,
            y,
            width: w,
            height: h,
            scale_factor: scale,
        }
    }

    #[test]
    fn clamp_or_reset_places_default_at_primary_bottom_right() {
        let primary = area("Main", 0.0, 0.0, 1920.0, 1080.0, 1.0);
        let (x, y) = clamp_or_reset_position(
            None,
            272.0,
            44.0,
            std::slice::from_ref(&primary),
            Some(&primary),
        );
        assert_eq!(x, 1920 - 272 - 20);
        assert_eq!(y, 1080 - 44 - 24);
    }

    #[test]
    fn clamp_or_reset_resets_when_saved_monitor_disconnected() {
        let primary = area("Main", 0.0, 0.0, 1920.0, 1080.0, 1.0);
        let saved = CapsuleWindowPos {
            x: 2600,
            y: 300,
            edge_docked: None,
            monitor_name: Some("External".to_string()),
        };
        let (x, y) = clamp_or_reset_position(
            Some(&saved),
            272.0,
            44.0,
            std::slice::from_ref(&primary),
            Some(&primary),
        );
        assert_eq!(x, 1920 - 272 - 20);
        assert_eq!(y, 1080 - 44 - 24);
    }

    #[test]
    fn clamp_or_reset_keeps_visible_position_with_8px_margin() {
        let main = area("Main", 0.0, 0.0, 1440.0, 900.0, 2.0);
        let saved = CapsuleWindowPos {
            x: 1300,
            y: 880,
            edge_docked: None,
            monitor_name: Some("Main".to_string()),
        };
        let (x, y) = clamp_or_reset_position(
            Some(&saved),
            272.0,
            44.0,
            std::slice::from_ref(&main),
            Some(&main),
        );
        // win_w_px = 544, margin = 12 (6px logical * 2.0 scale) -> max_x = 1440 - 544 - 12 = 884
        // win_h_px = 88, margin = 12 -> max_y = 900 - 88 - 12 = 800
        let margin = (WORK_AREA_MARGIN_LOGICAL * main.scale_factor).round() as i32;
        assert_eq!(x, 1440 - 544 - margin);
        assert_eq!(y, 900 - 88 - margin);
    }

    #[test]
    fn compute_resized_position_anchors_bottom_right_quadrant() {
        let main = area("Main", 0.0, 0.0, 1920.0, 1080.0, 1.0);
        let (x, y) = compute_resized_position(1620.0, 1000.0, 272.0, 44.0, 344.0, 360.0, &main);
        // Right edge 1892 - 344 = 1548; bottom edge 1044 - 360 = 684.
        assert_eq!(x, 1548);
        assert_eq!(y, 684);
    }

    #[test]
    fn compute_resized_position_anchors_top_left_quadrant() {
        let main = area("Main", 0.0, 0.0, 1920.0, 1080.0, 1.0);
        let (x, y) = compute_resized_position(40.0, 40.0, 272.0, 44.0, 344.0, 300.0, &main);
        assert_eq!(x, 40);
        assert_eq!(y, 40);
    }

    #[test]
    fn compute_resized_position_clamps_to_work_area_margin() {
        let main = area("Main", 0.0, 0.0, 1920.0, 1080.0, 1.0);
        let (x, y) = compute_resized_position(1910.0, 1070.0, 16.0, 60.0, 356.0, 460.0, &main);
        // Should clamp inside [margin, 1920 - 356 - margin] and [margin, 1080 - 460 - margin]
        let m = WORK_AREA_MARGIN_LOGICAL as i32;
        assert!((m..=1920 - 356 - m).contains(&x));
        assert!((m..=1080 - 460 - m).contains(&y));
    }

    #[test]
    fn detect_edge_dock_left() {
        let main = area("Main", 0.0, 0.0, 1920.0, 1080.0, 1.0);
        assert_eq!(detect_edge_dock(10.0, 272.0, &main), Some("docked_left"));
        assert_eq!(detect_edge_dock(0.0, 272.0, &main), Some("docked_left"));
    }

    #[test]
    fn detect_edge_dock_right() {
        let main = area("Main", 0.0, 0.0, 1440.0, 900.0, 2.0);
        // thresh = 24px -> right edge trigger when x + win_w >= 1416
        assert_eq!(detect_edge_dock(1145.0, 272.0, &main), Some("docked_right"));
    }

    #[test]
    fn detect_edge_dock_middle_none() {
        let main = area("Main", 0.0, 0.0, 1920.0, 1080.0, 1.0);
        assert_eq!(detect_edge_dock(800.0, 272.0, &main), None);
    }

    #[test]
    fn edge_drawer_positioning_and_nearest_side_selection() {
        let main = area("Main", 0.0, 0.0, 1920.0, 1080.0, 1.0);
        // Default initial position snaps flush to right edge at ~42% height.
        let (dx, dy) = resolve_initial_docked_position(
            None,
            DOCKED_W,
            DOCKED_H,
            DOCK_SIDE_RIGHT,
            std::slice::from_ref(&main),
            Some(&main),
        );
        assert_eq!(dx, 1920 - DOCKED_W as i32);
        assert_eq!(
            dy,
            (1080.0 * DEFAULT_DOCK_Y_RATIO - DOCKED_H / 2.0).round() as i32
        );

        // Left side expanded drawer anchors 6px inside left edge, vertically centered on handle.
        let (ex_l, ey_l) =
            compute_expanded_drawer_position(&main, 400.0, EXPANDED_W, 360.0, DOCK_SIDE_LEFT);
        assert_eq!(ex_l, WORK_AREA_MARGIN_LOGICAL as i32);
        assert_eq!(ey_l, 220);

        // Right side expanded drawer anchors 6px inside right edge, clamped at bottom.
        let (ex_r, ey_r) =
            compute_expanded_drawer_position(&main, 1060.0, EXPANDED_W, 360.0, DOCK_SIDE_RIGHT);
        assert_eq!(
            ex_r,
            1920 - EXPANDED_W as i32 - WORK_AREA_MARGIN_LOGICAL as i32
        );
        assert_eq!(ey_r, 1080 - 360 - WORK_AREA_MARGIN_LOGICAL as i32);

        // Nearest horizontal edge selection splits at monitor midpoint.
        assert_eq!(nearest_dock_side(100.0, DOCKED_W, &main), DOCK_SIDE_LEFT);
        assert_eq!(nearest_dock_side(1200.0, DOCKED_W, &main), DOCK_SIDE_RIGHT);

        // Saved position on disconnected monitor falls back to primary default ratio.
        let saved_ext = CapsuleWindowPos {
            x: 3000,
            y: 200,
            edge_docked: Some("left".to_string()),
            monitor_name: Some("Gone".to_string()),
        };
        let (fx, fy) = resolve_initial_docked_position(
            Some(&saved_ext),
            DOCKED_W,
            DOCKED_H,
            DOCK_SIDE_LEFT,
            std::slice::from_ref(&main),
            Some(&main),
        );
        assert_eq!(fx, 0);
        assert_eq!(
            fy,
            (1080.0 * DEFAULT_DOCK_Y_RATIO - DOCKED_H / 2.0).round() as i32
        );
    }

    #[test]
    fn compute_fitted_drawer_position_keeps_top_and_clamps_bottom() {
        let main = area("Main", 0.0, 0.0, 1440.0, 900.0, 1.0);
        // Normal growth keeps top (cur_x, cur_y) pinned.
        let (x1, y1) = compute_fitted_drawer_position(1082.0, 200.0, EXPANDED_W, 380.0, &main);
        assert_eq!(x1, 1082);
        assert_eq!(y1, 200);

        // Near bottom growth clamps upward so bottom margin stays inside work area.
        let (x2, y2) = compute_fitted_drawer_position(1082.0, 620.0, EXPANDED_W, 420.0, &main);
        assert_eq!(x2, 1082);
        assert_eq!(y2, 900 - 420 - WORK_AREA_MARGIN_LOGICAL as i32);
    }

    #[test]
    fn point_in_rect_handles_inside_border_and_outside() {
        assert!(point_in_rect(100.0, 200.0, 50.0, 150.0, 100.0, 100.0));
        // Inclusive borders
        assert!(point_in_rect(50.0, 150.0, 50.0, 150.0, 100.0, 100.0));
        assert!(point_in_rect(150.0, 250.0, 50.0, 150.0, 100.0, 100.0));
        // All four outside edges
        assert!(!point_in_rect(49.9, 200.0, 50.0, 150.0, 100.0, 100.0));
        assert!(!point_in_rect(150.1, 200.0, 50.0, 150.0, 100.0, 100.0));
        assert!(!point_in_rect(100.0, 149.9, 50.0, 150.0, 100.0, 100.0));
        assert!(!point_in_rect(100.0, 250.1, 50.0, 150.0, 100.0, 100.0));
    }
}
