//! 悬浮胶囊驾驶舱窗口生命周期与跨平台定位/行为封装（M2）。
//!
//! 设计原则：
//! - **按需创建/销毁**：默认关闭时不创建 `capsule` WebView 窗口；开启后创建，关闭后 `destroy()` 释放内存。
//! - **纯函数定位**：显示器工作区钳制、断连重置、四象限锚定缩放均抽为纯函数，便于单测验证。
//! - **无焦点打扰**：收起与贴边态保持 `set_focusable(false)`；仅展开态切为可聚焦，配合 `Focused(false)` 与 `Esc` 收起。
//! - **防闪烁与防误存**：模式切换期间设置 `capsule_blur_suppress_until_ms`（350ms），避免程序化 resize 触发 blur 或把临时缩放坐标写回 `app.settings`。

use std::sync::atomic::Ordering;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tauri::{
    AppHandle, Emitter, LogicalSize, Manager, PhysicalPosition, Position, Size, WebviewUrl,
    WebviewWindow, WebviewWindowBuilder,
};

use crate::commands::{AppState, SETTINGS_KEY};
use crate::domain::{AppSettingsDto, CapsuleWindowPos};

pub const CAPSULE_LABEL: &str = "capsule";
pub const CAPSULE_URL: &str = "index.html?view=capsule";

pub const COLLAPSED_W: f64 = 272.0;
pub const COLLAPSED_H: f64 = 44.0;
pub const DOCKED_W: f64 = 16.0;
pub const DOCKED_H: f64 = 60.0;
pub const EXPANDED_W: f64 = 344.0;
pub const EXPANDED_MIN_H: f64 = 220.0;
pub const EXPANDED_MAX_H: f64 = 440.0;

pub const MODE_COLLAPSED: u8 = 0;
pub const MODE_DOCKED_LEFT: u8 = 1;
pub const MODE_DOCKED_RIGHT: u8 = 2;
pub const MODE_EXPANDED: u8 = 3;

pub const WORK_AREA_MARGIN_LOGICAL: f64 = 8.0;
pub const DEFAULT_BOTTOM_MARGIN_LOGICAL: f64 = 24.0;
pub const DEFAULT_RIGHT_MARGIN_LOGICAL: f64 = 20.0;
pub const RESIZE_SUPPRESS_MS: u64 = 350;
pub const POS_SAVE_DEBOUNCE_MS: u64 = 500;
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
        let pos = m.position();
        let size = m.size();
        Self {
            name: m.name().cloned(),
            x: pos.x as f64,
            y: pos.y as f64,
            width: size.width as f64,
            height: size.height as f64,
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
/// - 若坐标落在任一当前在线显示器内，钳制到该显示器工作区内（保留逻辑 8px 边距）；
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
/// - 最终结果钳制在显示器工作区 + 8px 边距内。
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

#[cfg(target_os = "macos")]
pub fn apply_macos_capsule_behavior(win: &WebviewWindow) {
    let win_c = win.clone();
    let _ = win.run_on_main_thread(move || {
        use objc2_app_kit::{NSFloatingWindowLevel, NSWindow, NSWindowCollectionBehavior};

        let Ok(ptr) = win_c.ns_window() else {
            return;
        };
        if ptr.is_null() {
            return;
        }
        // SAFETY: Tauri returns a valid NSWindow* on the main thread for a live WebviewWindow.
        unsafe {
            let ns_win: &NSWindow = &*(ptr as *const NSWindow);
            ns_win.setLevel(NSFloatingWindowLevel);
            ns_win.setCollectionBehavior(
                NSWindowCollectionBehavior::CanJoinAllSpaces
                    | NSWindowCollectionBehavior::FullScreenAuxiliary,
            );
            ns_win.setHidesOnDeactivate(false);
        }
    });
}

#[cfg(not(target_os = "macos"))]
pub fn apply_macos_capsule_behavior(_win: &WebviewWindow) {}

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
        state
            .capsule_blur_suppress_until_ms
            .store(now_ms().saturating_add(ms), Ordering::SeqCst);
    }
}

fn current_capsule_mode(app: &AppHandle) -> u8 {
    app.try_state::<AppState>()
        .map(|s| s.capsule_mode.load(Ordering::SeqCst))
        .unwrap_or(MODE_COLLAPSED)
}

fn set_capsule_mode_flag(app: &AppHandle, code: u8) {
    if let Some(state) = app.try_state::<AppState>() {
        state.capsule_mode.store(code, Ordering::SeqCst);
    }
}

/// 按需创建并显示悬浮胶囊窗口；若窗口已存在则更新防护与行为并显示。
pub fn ensure_capsule_open(app: &AppHandle, settings: &AppSettingsDto) -> Result<(), String> {
    if let Some(win) = app.get_webview_window(CAPSULE_LABEL) {
        let _ = win.set_content_protected(settings.capsule_exclude_from_capture);
        let _ = win.set_always_on_top(true);
        let _ = win.set_visible_on_all_workspaces(true);
        let _ = win.set_skip_taskbar(true);
        let mode = current_capsule_mode(app);
        if mode != MODE_EXPANDED {
            let _ = win.set_focusable(false);
        }
        apply_macos_capsule_behavior(&win);
        suppress_capsule_blur_and_save(app, RESIZE_SUPPRESS_MS);
        let _ = win.show();
        return Ok(());
    }

    let initial_mode = match settings
        .capsule_position
        .as_ref()
        .and_then(|p| p.edge_docked.as_deref())
    {
        Some("left") => MODE_DOCKED_LEFT,
        Some("right") => MODE_DOCKED_RIGHT,
        _ => MODE_COLLAPSED,
    };
    let (init_w, init_h) = match initial_mode {
        MODE_DOCKED_LEFT | MODE_DOCKED_RIGHT => (DOCKED_W, DOCKED_H),
        _ => (COLLAPSED_W, COLLAPSED_H),
    };

    let url = format!("{CAPSULE_URL}&mode={}", mode_str_from_code(initial_mode));
    let builder = WebviewWindowBuilder::new(app, CAPSULE_LABEL, WebviewUrl::App(url.into()))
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
        .visible(false);

    let win = builder
        .build()
        .map_err(|e| format!("ERR_CAPSULE_CREATE_FAILED|{e}"))?;

    let monitors: Vec<WorkArea> = win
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

    let (x, y) = clamp_or_reset_position(
        settings.capsule_position.as_ref(),
        init_w,
        init_h,
        &monitors,
        primary.as_ref(),
    );

    set_capsule_mode_flag(app, initial_mode);
    suppress_capsule_blur_and_save(app, RESIZE_SUPPRESS_MS);
    let _ = win.set_position(Position::Physical(PhysicalPosition::new(x, y)));
    let _ = win.set_focusable(false);
    let _ = win.set_content_protected(settings.capsule_exclude_from_capture);
    apply_macos_capsule_behavior(&win);
    let _ = win.show();
    let _ = app.emit("capsule://mode", mode_str_from_code(initial_mode));
    Ok(())
}

/// 销毁悬浮胶囊窗口以彻底释放 WebView 内存。
pub fn destroy_capsule(app: &AppHandle) {
    if let Some(win) = app.get_webview_window(CAPSULE_LABEL) {
        let _ = win.destroy();
    }
    set_capsule_mode_flag(app, MODE_COLLAPSED);
}

/// 隐藏悬浮胶囊（会议/演示场景一键隐藏，不改动启用开关）。
pub fn hide_capsule(app: &AppHandle) {
    if current_capsule_mode(app) == MODE_EXPANDED {
        let _ = set_capsule_mode(app, "collapsed", None);
    }
    if let Some(win) = app.get_webview_window(CAPSULE_LABEL) {
        let _ = win.hide();
    }
}

/// 切换悬浮胶囊显示状态；返回切换后是否可见。
pub fn toggle_capsule_visible(app: &AppHandle, settings: &AppSettingsDto) -> Result<bool, String> {
    if let Some(win) = app.get_webview_window(CAPSULE_LABEL) {
        if win.is_visible().unwrap_or(false) {
            hide_capsule(app);
            return Ok(false);
        }
        ensure_capsule_open(app, settings)?;
        return Ok(true);
    }
    ensure_capsule_open(app, settings)?;
    Ok(true)
}

/// 动态更新防截屏保护标记（无需重建窗口）。
pub fn apply_capsule_content_protection(app: &AppHandle, exclude: bool) {
    if let Some(win) = app.get_webview_window(CAPSULE_LABEL) {
        let _ = win.set_content_protected(exclude);
    }
}

/// 切换胶囊窗口形态：`collapsed` | `docked_left` | `docked_right` | `expanded`。
pub fn set_capsule_mode(
    app: &AppHandle,
    mode: &str,
    expanded_height: Option<f64>,
) -> Result<String, String> {
    let Some(next_code) = mode_code_from_str(mode) else {
        return Err(format!("ERR_CAPSULE_INVALID_MODE|{mode}"));
    };
    let Some(win) = app.get_webview_window(CAPSULE_LABEL) else {
        return Ok(mode_str_from_code(next_code).to_string());
    };

    let prev_code = current_capsule_mode(app);
    let area = find_monitor_area_for_window(app, &win);
    let scale = area
        .as_ref()
        .map(|a| a.scale_factor)
        .or_else(|| win.scale_factor().ok())
        .unwrap_or(1.0)
        .max(0.5);

    let (next_w_log, next_h_log) = match next_code {
        MODE_DOCKED_LEFT | MODE_DOCKED_RIGHT => (DOCKED_W, DOCKED_H),
        MODE_EXPANDED => {
            let h = expanded_height
                .unwrap_or(340.0)
                .clamp(EXPANDED_MIN_H, EXPANDED_MAX_H);
            (EXPANDED_W, h)
        }
        _ => (COLLAPSED_W, COLLAPSED_H),
    };

    let (cur_x, cur_y) = win
        .outer_position()
        .map(|p| (p.x as f64, p.y as f64))
        .unwrap_or((0.0, 0.0));
    let (cur_w, cur_h) = win
        .outer_size()
        .map(|s| (s.width as f64, s.height as f64))
        .unwrap_or((COLLAPSED_W * scale, COLLAPSED_H * scale));

    let next_w_px = next_w_log * scale;
    let next_h_px = next_h_log * scale;

    let target_pos = area.as_ref().map(|a| match next_code {
        MODE_DOCKED_LEFT => {
            let y = (cur_y + cur_h / 2.0 - next_h_px / 2.0).clamp(
                a.y + WORK_AREA_MARGIN_LOGICAL * scale,
                (a.y + a.height - next_h_px - WORK_AREA_MARGIN_LOGICAL * scale)
                    .max(a.y + WORK_AREA_MARGIN_LOGICAL * scale),
            );
            (a.x.round() as i32, y.round() as i32)
        }
        MODE_DOCKED_RIGHT => {
            let y = (cur_y + cur_h / 2.0 - next_h_px / 2.0).clamp(
                a.y + WORK_AREA_MARGIN_LOGICAL * scale,
                (a.y + a.height - next_h_px - WORK_AREA_MARGIN_LOGICAL * scale)
                    .max(a.y + WORK_AREA_MARGIN_LOGICAL * scale),
            );
            ((a.x + a.width - next_w_px).round() as i32, y.round() as i32)
        }
        MODE_COLLAPSED if prev_code == MODE_DOCKED_LEFT => {
            let x = a.x + WORK_AREA_MARGIN_LOGICAL * scale;
            let y = (cur_y + cur_h / 2.0 - next_h_px / 2.0).clamp(
                a.y + WORK_AREA_MARGIN_LOGICAL * scale,
                (a.y + a.height - next_h_px - WORK_AREA_MARGIN_LOGICAL * scale)
                    .max(a.y + WORK_AREA_MARGIN_LOGICAL * scale),
            );
            (x.round() as i32, y.round() as i32)
        }
        MODE_COLLAPSED if prev_code == MODE_DOCKED_RIGHT => {
            let x = a.x + a.width - next_w_px - WORK_AREA_MARGIN_LOGICAL * scale;
            let y = (cur_y + cur_h / 2.0 - next_h_px / 2.0).clamp(
                a.y + WORK_AREA_MARGIN_LOGICAL * scale,
                (a.y + a.height - next_h_px - WORK_AREA_MARGIN_LOGICAL * scale)
                    .max(a.y + WORK_AREA_MARGIN_LOGICAL * scale),
            );
            (x.round() as i32, y.round() as i32)
        }
        _ => compute_resized_position(cur_x, cur_y, cur_w, cur_h, next_w_px, next_h_px, a),
    });

    suppress_capsule_blur_and_save(app, RESIZE_SUPPRESS_MS);
    set_capsule_mode_flag(app, next_code);

    let _ = win.set_size(Size::Logical(LogicalSize::new(next_w_log, next_h_log)));
    if let Some((tx, ty)) = target_pos {
        let _ = win.set_position(Position::Physical(PhysicalPosition::new(tx, ty)));
    }

    if next_code == MODE_EXPANDED {
        let _ = win.set_focusable(true);
        let _ = win.set_focus();
    } else {
        let _ = win.set_focusable(false);
    }

    if matches!(
        next_code,
        MODE_COLLAPSED | MODE_DOCKED_LEFT | MODE_DOCKED_RIGHT
    ) {
        if let Some((tx, ty)) = target_pos {
            persist_capsule_dock_state(
                app,
                tx,
                ty,
                match next_code {
                    MODE_DOCKED_LEFT => Some("left"),
                    MODE_DOCKED_RIGHT => Some("right"),
                    _ => None,
                },
                area.as_ref().and_then(|a| a.name.clone()),
            );
        }
    }

    let mode_str = mode_str_from_code(next_code).to_string();
    let _ = app.emit("capsule://mode", &mode_str);
    Ok(mode_str)
}

/// 失焦时若处于展开态且不在防抖抑制窗内，自动收起为胶囊态。
pub fn collapse_if_expanded(app: &AppHandle) {
    let Some(state) = app.try_state::<AppState>() else {
        return;
    };
    if state.capsule_mode.load(Ordering::SeqCst) != MODE_EXPANDED {
        return;
    }
    if now_ms() < state.capsule_blur_suppress_until_ms.load(Ordering::SeqCst) {
        return;
    }
    let _ = set_capsule_mode(app, "collapsed", None);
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

/// 防抖持久化拖拽后的胶囊位置（500ms）；忽略缩放抑制窗与展开态的临时位移。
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
    let edge_docked = match mode {
        MODE_DOCKED_LEFT => Some("left".to_string()),
        MODE_DOCKED_RIGHT => Some("right".to_string()),
        _ => None,
    };

    let app_bg = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_millis(POS_SAVE_DEBOUNCE_MS)).await;
        if gen_ref.load(Ordering::SeqCst) != gen {
            return;
        }
        if mode == MODE_COLLAPSED {
            if let Some(win) = app_bg.get_webview_window(CAPSULE_LABEL) {
                if let Some(area) = find_monitor_area_for_window(&app_bg, &win) {
                    let win_w = win
                        .outer_size()
                        .map(|s| s.width as f64)
                        .unwrap_or(COLLAPSED_W * area.scale_factor);
                    if let Some(dock_mode) = detect_edge_dock(x as f64, win_w, &area) {
                        let app_c = app_bg.clone();
                        let _ = app_bg.run_on_main_thread(move || {
                            let _ = set_capsule_mode(&app_c, dock_mode, None);
                        });
                        return;
                    }
                }
            }
        }
        let _ = crate::storage::db_call(&db, move |db| {
            db.update_json_setting(SETTINGS_KEY, move |raw| {
                let mut settings = raw
                    .and_then(|j| serde_json::from_str::<AppSettingsDto>(j).ok())
                    .unwrap_or_default();
                settings.capsule_position = Some(CapsuleWindowPos {
                    x,
                    y,
                    edge_docked: edge_docked.clone(),
                    monitor_name: monitor_name.clone(),
                });
                Ok(Some(serde_json::to_string(&settings)?))
            })
        })
        .await;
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
        // win_w_px = 544, margin = 16 -> max_x = 1440 - 544 - 16 = 880
        // win_h_px = 88, margin = 16 -> max_y = 900 - 88 - 16 = 796
        assert_eq!(x, 880);
        assert_eq!(y, 796);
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
        let (x, y) = compute_resized_position(1910.0, 1070.0, 16.0, 60.0, 344.0, 440.0, &main);
        // Should clamp inside [8, 1920 - 344 - 8] and [8, 1080 - 440 - 8]
        assert!((8..=1920 - 344 - 8).contains(&x));
        assert!((8..=1080 - 440 - 8).contains(&y));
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
}
