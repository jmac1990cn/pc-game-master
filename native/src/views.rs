//! 主界面绘制：顶栏、大屏卷轴 / 桌面网格、详情页、屏保、电源菜单、关机条、状态提示与通用控件。

use crate::app::*;
use crate::backend;
use crate::theme::{self, *};
use eframe::egui::{
    self, Align2, Color32, CornerRadius, CursorIcon, FontId, Rect, Response, Sense, Stroke, StrokeKind, Ui, Vec2,
};
use chrono::Datelike;
use serde_json::Value;
use std::sync::Arc;
use std::time::Duration;

pub const TOPBAR_H: f32 = 56.0;
pub const SIDEBAR_W: f32 = 300.0;

#[derive(Clone, Copy, PartialEq)]
pub enum BtnKind {
    Normal,
    Primary,
    Danger,
    Transparent,
}

/* ----------------------------- 文字 / 控件辅助 ----------------------------- */

pub fn text_size(ui: &Ui, text: &str, font: &FontId) -> Vec2 {
    ui.fonts(|f| f.layout_no_wrap(text.to_string(), font.clone(), Color32::WHITE).size())
}

pub fn ellipsize(ui: &Ui, text: &str, font: &FontId, max_w: f32) -> String {
    if text.is_empty() {
        return String::new();
    }
    if text_size(ui, text, font).x <= max_w {
        return text.to_string();
    }
    let mut out = String::new();
    for ch in text.chars() {
        let mut trial = out.clone();
        trial.push(ch);
        trial.push('…');
        if text_size(ui, &trial, font).x > max_w {
            break;
        }
        out.push(ch);
    }
    if out.is_empty() {
        "…".into()
    } else {
        out.push('…');
        out
    }
}

pub fn draw_text_clipped(ui: &Ui, painter: &egui::Painter, pos: egui::Pos2, max_w: f32, text: &str, font: &FontId, color: Color32) {
    let s = ellipsize(ui, text, font, max_w);
    painter.text(pos, Align2::LEFT_CENTER, s, font.clone(), color);
}

pub fn draw_button_state(
    ui: &Ui,
    rect: Rect,
    label: &str,
    kind: BtnKind,
    focused: bool,
    enabled: bool,
    font: &FontId,
) -> bool {
    let resp = ui.interact(
        rect,
        ui.id().with(("btn", rect.left().to_bits(), rect.top().to_bits(), rect.width().to_bits(), label)),
        if enabled { Sense::click() } else { Sense::hover() },
    );
    if enabled && resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    paint_button(ui.painter(), rect, label, kind, resp.hovered() && enabled, focused, enabled, font);
    enabled && resp.clicked()
}

pub fn paint_button(
    painter: &egui::Painter,
    rect: Rect,
    label: &str,
    kind: BtnKind,
    hovered: bool,
    focused: bool,
    enabled: bool,
    font: &FontId,
) {
    let radius: u8 = match kind {
        BtnKind::Transparent => (rect.height() / 2.0).clamp(4.0, 24.0) as u8,
        _ => 9,
    };
    let (mut fill, mut stroke, mut text) = match kind {
        BtnKind::Normal => (rgba(PANEL2, 210), Stroke::new(1.0_f32, BORDER), TEXT),
        BtnKind::Primary => (ACCENT2, Stroke::new(1.0_f32, ACCENT2), Color32::WHITE),
        BtnKind::Danger => (rgba(PANEL2, 210), Stroke::new(1.0_f32, BORDER), TEXT),
        BtnKind::Transparent => (Color32::from_rgba_unmultiplied(255, 255, 255, 18), Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 60)), Color32::WHITE),
    };
    if hovered {
        match kind {
            BtnKind::Normal => {
                fill = Color32::from_rgba_unmultiplied(10, 14, 21, 220);
                stroke = Stroke::new(1.0_f32, ACCENT);
            }
            BtnKind::Primary => fill = lighten(ACCENT2, 0.12),
            BtnKind::Danger => {
                fill = Color32::from_rgba_unmultiplied(10, 14, 21, 220);
                stroke = Stroke::new(1.0_f32, DANGER);
                text = DANGER;
            }
            _ => {}
        }
    }
    if !enabled {
        fill = rgba(fill, 120);
        text = rgba(text, 110);
    }
    painter.rect(rect, CornerRadius::same(radius), fill, stroke, StrokeKind::Inside);
    if focused {
        painter.rect_stroke(
            rect.expand(2.0),
            CornerRadius::same(radius.saturating_add(2)),
            Stroke::new(2.5_f32, rgba(ACCENT, 200)),
            StrokeKind::Outside,
        );
    }
    painter.text(rect.center(), Align2::CENTER_CENTER, label, font.clone(), text);
}

/// 画一个小勾选框；返回是否点击切换
pub fn draw_checkbox(ui: &Ui, rect: Rect, checked: bool) -> bool {
    let resp = ui.interact(rect, ui.id().with(("chk", rect.left().to_bits(), rect.top().to_bits())), Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    let p = ui.painter();
    let box_rect = Rect::from_center_size(rect.center(), Vec2::splat(16.0));
    let fill = if checked { ACCENT2 } else { PANEL2 };
    let stroke = Stroke::new(1.0_f32, if checked || resp.hovered() { ACCENT } else { BORDER });
    p.rect(box_rect, CornerRadius::same(4), fill, stroke, StrokeKind::Inside);
    if checked {
        p.line_segment(
            [egui::pos2(box_rect.left() + 3.5, box_rect.center().y), egui::pos2(box_rect.center().x - 0.5, box_rect.bottom() - 4.0)],
            Stroke::new(2.0_f32, Color32::WHITE),
        );
        p.line_segment(
            [egui::pos2(box_rect.center().x - 0.5, box_rect.bottom() - 4.0), egui::pos2(box_rect.right() - 3.0, box_rect.top() + 4.0)],
            Stroke::new(2.0_f32, Color32::WHITE),
        );
    }
    resp.clicked()
}

pub fn wrap_galley(ui: &Ui, text: &str, font: &FontId, color: Color32, max_w: f32) -> Arc<egui::Galley> {
    ui.fonts(|f| f.layout(text.to_string(), font.clone(), color, max_w))
}

/// 8 向环绕偏移：用于给文字加深色描边，保证在亮色背景上也有足够对比度
const HALO_OFFSETS_8: [(f32, f32); 8] = [
    (1.0, 0.0),
    (-1.0, 0.0),
    (0.0, 1.0),
    (0.0, -1.0),
    (0.71, 0.71),
    (-0.71, 0.71),
    (0.71, -0.71),
    (-0.71, -0.71),
];

/// 带深色描边 + 柔影的多行文字（白字放在亮色背景上也清晰可辨，不使用任何底板/遮罩）
pub fn paint_galley_outlined(p: &egui::Painter, pos: egui::Pos2, galley: &Arc<egui::Galley>, fill: Color32, halo: Color32, r: f32) {
    p.galley(pos + egui::vec2(0.0, r * 1.4), galley.clone(), rgba(Color32::BLACK, 120));
    for (dx, dy) in HALO_OFFSETS_8 {
        p.galley(pos + egui::vec2(dx * r, dy * r), galley.clone(), halo);
    }
    p.galley(pos, galley.clone(), fill);
}

/// 带深色描边 + 柔影的单行文字
pub fn paint_text_outlined(p: &egui::Painter, pos: egui::Pos2, align: Align2, text: &str, font: FontId, fill: Color32, halo: Color32, r: f32) {
    p.text(pos + egui::vec2(0.0, r * 1.4), align, text, font.clone(), rgba(Color32::BLACK, 120));
    for (dx, dy) in HALO_OFFSETS_8 {
        p.text(pos + egui::vec2(dx * r, dy * r), align, text, font.clone(), halo);
    }
    p.text(pos, align, text, font, fill);
}

pub fn format_playtime(minutes: i64) -> String {
    let m = minutes.max(0);
    if m == 0 {
        return String::new();
    }
    if m < 60 {
        return format!("已玩 {} 分钟", m);
    }
    let h = m as f64 / 60.0;
    if h < 10.0 {
        format!("已玩 {:.1} 小时", h)
    } else if h < 1000.0 {
        format!("已玩 {} 小时", h.round() as i64)
    } else {
        format!("已玩 {:.1} 千小时", (h / 100.0).round() / 10.0)
    }
}

pub fn format_last_played(ts: i64) -> String {
    if ts <= 0 {
        return String::new();
    }
    let now = chrono::Local::now().timestamp_millis();
    let days = (now - ts) / 86_400_000;
    if days <= 0 {
        "今天玩过".into()
    } else if days == 1 {
        "昨天玩过".into()
    } else if days < 30 {
        format!("{} 天前玩过", days)
    } else if days < 365 {
        format!("{} 个月前玩过", days / 30)
    } else {
        use chrono::TimeZone;
        match chrono::Local.timestamp_millis_opt(ts).single() {
            Some(dt) => format!("最后游玩 {}/{}/{}", dt.year(), dt.month(), dt.day()),
            None => String::new(),
        }
    }
}

fn first_char(s: &str) -> String {
    s.trim().chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_else(|| "?".into())
}

fn guide_url(kind: &str, name: &str) -> String {
    match kind {
        "text" => {
            let q = format!("{} 攻略 (site:3dmgame.com OR site:gamersky.com OR site:ali213.net)", name);
            format!("https://www.bing.com/search?q={}", crate::netfetch::url_encode_component(&q))
        }
        "video" => format!("https://search.bilibili.com/all?keyword={}", crate::netfetch::url_encode_component(&format!("{} 全流程攻略", name))),
        _ => "https://www.doubao.com/".to_string(),
    }
}

/* ----------------------------- 主界面（网格 / 大屏） ----------------------------- */

impl App {
    pub fn paint_background(&mut self, ui: &Ui, rect: Rect, url: &str) {
        if url.is_empty() {
            ui.painter().rect_filled(rect, 0, BG);
            return;
        }
        let ctx = ui.ctx().clone();
        if let Some((tid, sz)) = self.images.get(&ctx, url, 1920, 1080) {
            theme::paint_cover(ui.painter(), rect, tid, sz, Color32::WHITE);
        } else {
            ui.painter().rect_filled(rect, 0, BG);
        }
    }

    pub fn paint_home(&mut self, ui: &mut Ui) {
        let screen = ui.max_rect();
        let (w, h) = (screen.width(), screen.height());
        let desktop = self.mode_desktop;

        // 1) 背景（大屏模式：选中游戏大背景；缺失则用封面兜底，并尝试补全）
        if !desktop {
            let g = self.selected_game().cloned();
            if let Some(g) = g {
                let bg = backend::get_str(&g, "background").to_string();
                let cover = backend::get_str(&g, "cover").to_string();
                let url = if !bg.is_empty() { bg.clone() } else { cover.clone() };
                self.paint_background(ui, screen, &url);
                // 顶部/底部压暗保证文字可读
                let p = ui.painter();
                theme::paint_vgradient(p, Rect::from_min_size(screen.min, egui::vec2(w, 86.0)), rgba(Color32::BLACK, 150), rgba(Color32::BLACK, 0), 12);
                theme::paint_vgradient(
                    p,
                    Rect::from_min_max(egui::pos2(screen.left(), screen.bottom() - h * 0.46), screen.max),
                    rgba(Color32::BLACK, 0),
                    rgba(Color32::BLACK, 185),
                    16,
                );
                let appid = backend::get_str(&g, "appid").to_string();
                if !appid.is_empty() && (bg.is_empty() || bg.starts_with("http")) && self.bg_fetching.insert(appid.clone()) {
                    self.backend.metadata_async("hero", appid, false);
                }
            } else {
                ui.painter().rect_filled(screen, 0, BG);
            }
        } else {
            // 桌面模式：选中游戏的背景铺满整个窗口（含顶栏与侧栏下方），让左右区域与顶栏融为一张画面
            let bg_url = self
                .selected_game()
                .map(|g| {
                    let b = backend::get_str(g, "background");
                    if !b.is_empty() { b.to_string() } else { backend::get_str(g, "cover").to_string() }
                })
                .unwrap_or_default();
            self.paint_background(ui, screen, &bg_url);
            let p = ui.painter();
            // 顶部压暗，保证透明顶栏文字可读
            theme::paint_vgradient(p, Rect::from_min_size(screen.min, egui::vec2(w, 120.0)), rgba(Color32::BLACK, 150), rgba(Color32::BLACK, 0), 12);
            // 底部压暗，保证详情信息可读
            theme::paint_vgradient(
                p,
                Rect::from_min_max(egui::pos2(screen.left(), screen.bottom() - h * 0.72), screen.max),
                rgba(Color32::BLACK, 0),
                rgba(Color32::BLACK, 170),
                18,
            );
            // 左侧压暗并向右平滑渐隐：侧栏不再有独立底板与分割线，与右侧详情自然融合
            let fade_w = SIDEBAR_W + (w - SIDEBAR_W) * 0.55;
            theme::paint_hgradient(
                p,
                Rect::from_min_max(egui::pos2(screen.left(), screen.top()), egui::pos2(screen.left() + fade_w, screen.bottom())),
                rgba(Color32::from_rgb(9, 12, 18), 205),
                rgba(Color32::from_rgb(9, 12, 18), 0),
            );
        }

        // 2) 顶栏（始终透明，直接浮在背景图上）
        let top_rect = Rect::from_min_size(screen.min, egui::vec2(w, TOPBAR_H));
        self.paint_topbar(ui, top_rect, true);

        if desktop {
            self.sync_desktop_detail();
            self.paint_desktop_body(ui, screen);
        } else {
            self.paint_bigscreen_strip(ui, screen);
        }

        // 空列表提示
        if self.filtered.is_empty() {
            let msg = "没有检测到游戏。点右上角「＋ 添加」手动添加，或去「设置」检查各平台扫描开关。";
            let font = normal_font(16.0);
            let gal = wrap_galley(ui, msg, &font, MUTED, (w * 0.6).max(300.0));
            let pos = egui::pos2(w / 2.0 - gal.size().x / 2.0, h / 2.0 - gal.size().y / 2.0);
            ui.painter().galley(pos, gal, MUTED);
        }
    }

    fn paint_topbar(&mut self, ui: &mut Ui, rect: Rect, over_bg: bool) {
        let p = ui.painter().clone();
        let cy = rect.center().y;
        let pad = 18.0;

        // 右侧动作按钮（从右往左排）
        let mode_label = if self.mode_desktop { "大屏模式" } else { "桌面模式" };
        let acts: Vec<(String, &'static str)> = vec![
            ("＋ 添加".into(), "add"),
            ("扫描".into(), "scan"),
            ("刷新".into(), "rescan"),
            (mode_label.into(), "mode"),
            ("设置".into(), "settings"),
            ("电源".into(), "power"),
        ];
        let btn_font = normal_font(13.5);
        let mut act_rects: Vec<(Rect, &'static str)> = Vec::new();
        let mut rx = rect.right() - pad;
        for (label, act) in acts.iter().rev() {
            let tw = text_size(ui, label, &btn_font).x;
            let bw = if label == "⏻" { 40.0 } else { (tw + 26.0).max(44.0) };
            let r = Rect::from_min_size(egui::pos2(rx - bw, cy - 17.0), egui::vec2(bw, 34.0));
            act_rects.push((r, act));
            rx -= bw + 8.0;
        }
        let actions_left = rx;

        // 搜索框左对齐（窗口标题栏已显示软件名，不再重复绘制品牌）
        let search_w = (rect.width() * 0.17).clamp(140.0, 230.0);
        let sx = rect.left() + pad;
        let search_rect = Rect::from_min_size(egui::pos2(sx, cy - 17.0), egui::vec2(search_w, 34.0));
        let search_bg = if over_bg {
            Color32::from_rgba_unmultiplied(12, 16, 24, 165)
        } else {
            PANEL2
        };
        p.rect(search_rect, CornerRadius::same(17), search_bg, Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 46)), StrokeKind::Inside);
        let search_resp = ui.put(
            search_rect.shrink2(egui::vec2(12.0, 5.0)),
            egui::TextEdit::singleline(&mut self.search)
                .frame(false)
                .hint_text(egui::RichText::new("搜索游戏…").color(rgba(TEXT, 150)))
                .text_color(TEXT)
                .font(normal_font(13.0)),
        );
        if search_resp.changed() {
            self.apply_filter();
        }

        // 平台筛选
        let filters_left = search_rect.right() + 12.0;
        let filter_right = actions_left - 8.0;
        let pill_font = normal_font(12.8);
        let mut fx = filters_left;
        let painter_clip = p.with_clip_rect(Rect::from_min_max(egui::pos2(filters_left, rect.top()), egui::pos2(filter_right.max(filters_left), rect.bottom())));
        for (key, label) in PLATFORMS {
            let tw = text_size(ui, label, &pill_font).x;
            let bw = tw + 24.0;
            if fx + bw > filter_right + 30.0 {
                break;
            }
            let r = Rect::from_min_size(egui::pos2(fx, cy - 15.0), egui::vec2(bw, 30.0));
            let active = self.filter == key;
            let resp = ui.interact(r, ui.id().with(("filter", key)), Sense::click());
            if resp.hovered() {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            }
            let (fill, stroke, color) = if active {
                (ACCENT2, Stroke::new(1.0_f32, ACCENT2), Color32::WHITE)
            } else if resp.hovered() {
                (Color32::from_rgba_unmultiplied(12, 16, 24, 210), Stroke::new(1.0_f32, ACCENT), Color32::WHITE)
            } else {
                (
                    if over_bg { Color32::from_rgba_unmultiplied(12, 16, 24, 140) } else { PANEL2 },
                    Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 42)),
                    Color32::from_rgb(0xdb, 0xe4, 0xf2),
                )
            };
            painter_clip.rect(r, CornerRadius::same(15), fill, stroke, StrokeKind::Inside);
            painter_clip.text(r.center(), Align2::CENTER_CENTER, label, pill_font.clone(), color);
            if resp.clicked() {
                self.filter = key;
                self.selected = 0;
                self.apply_filter();
            }
            fx += bw + 7.0;
        }

        // 动作按钮交互
        for (r, act) in act_rects {
            let power_open = self.power_menu && act == "power";
            let (fill, stroke, color) = if power_open {
                (Color32::from_rgba_unmultiplied(12, 16, 24, 220), Stroke::new(1.0_f32, DANGER), DANGER)
            } else if over_bg {
                (
                    Color32::from_rgba_unmultiplied(12, 16, 24, 150),
                    Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 42)),
                    TEXT,
                )
            } else {
                (PANEL2, Stroke::new(1.0_f32, BORDER), TEXT)
            };
            let resp = ui.interact(r, ui.id().with(("act", act)), Sense::click());
            if resp.hovered() {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            }
            let (f2, s2) = if resp.hovered() && !power_open {
                (Color32::from_rgba_unmultiplied(12, 16, 24, 215), Stroke::new(1.0_f32, ACCENT))
            } else {
                (fill, stroke)
            };
            p.rect(r, CornerRadius::same(9), f2, s2, StrokeKind::Inside);
            p.text(r.center(), Align2::CENTER_CENTER, acts.iter().find(|(_, a)| *a == act).map(|(l, _)| l.as_str()).unwrap_or(""), btn_font.clone(), color);
            if resp.clicked() {
                match act {
                    "add" => self.open_add(),
                    "scan" => self.open_scan(),
                    "rescan" => {
                        self.status("正在扫描已安装游戏…");
                        let list = self.backend.scan();
                        self.games = list;
                        self.apply_filter();
                        let n = self.games.len();
                        let c = self.backend.metadata_library_count();
                        self.status(format!("共 {} 款游戏 · 信息库 {} 条", n, c));
                    }
                    "mode" => self.toggle_mode(),
                    "settings" => self.open_settings(),
                    "power" => {
                        self.power_menu = !self.power_menu;
                        self.power_focus = 0;
                    }
                    _ => {}
                }
            }
        }
    }

    /* ----------------------------- 大屏模式：横向卷轴 ----------------------------- */

    fn paint_bigscreen_strip(&mut self, ui: &mut Ui, screen: Rect) {
        let w = screen.width();
        let h = screen.height();
        let n = self.filtered.len();
        if n == 0 {
            return;
        }
        let gap = 20.0;
        let pad_x = 48.0;
        let strip_top = TOPBAR_H + (h - TOPBAR_H) * 0.66;
        let strip = Rect::from_min_max(egui::pos2(screen.left(), strip_top), egui::pos2(screen.right(), screen.bottom()));
        let strip_h = strip.height();
        let tile_h = ((strip_h - 48.0) * 0.82).clamp(96.0, 430.0);
        let tile_w = (tile_h * 3.0 / 4.4).round();
        let content_w = pad_x * 2.0 + n as f32 * tile_w + (n as f32 - 1.0) * gap;
        let max_scroll = (content_w - w).max(0.0);

        // 选中项居中
        let sel = self.selected.min(n - 1);
        let sel_center = pad_x + tile_w / 2.0 + sel as f32 * (tile_w + gap);
        let target = if max_scroll <= 0.0 { 0.0 } else { (sel_center - w / 2.0).clamp(0.0, max_scroll) };
        let diff = target - self.scroll_x;
        if diff.abs() > 0.5 {
            self.scroll_x += diff * 0.22;
            ui.ctx().request_repaint();
        } else {
            self.scroll_x = target;
        }

        let clip_p = ui.painter().with_clip_rect(strip);
        let center_y = strip.center().y;
        for i in 0..n {
            let g = &self.filtered[i].clone();
            let selected = i == sel;
            let scale = if selected { 1.07 } else { 1.0 };
            let tw = tile_w * scale;
            let th = tile_h * scale;
            let cx = screen.left() + pad_x + tile_w / 2.0 + i as f32 * (tile_w + gap) - self.scroll_x;
            let cy = center_y + if selected { -8.0 } else { 0.0 };
            let r = Rect::from_center_size(egui::pos2(cx, cy), egui::vec2(tw, th));
            if r.right() < strip.left() - 40.0 || r.left() > strip.right() + 40.0 {
                continue;
            }
            let resp = self.paint_one_tile(ui, &clip_p, r, g, i, selected, &strip);
            if resp.double_clicked() {
                let id = backend::get_str(g, "id").to_string();
                self.launch(&id, None);
            } else if resp.clicked() {
                let id = backend::get_str(g, "id").to_string();
                self.open_detail(&id);
            }
        }
        // 滚轮在卡片区时由 handle_keys 处理左右移动
        let _ = &strip;
    }

    /* ----------------------------- 桌面模式：侧栏 + 网格 ----------------------------- */

    fn paint_desktop_body(&mut self, ui: &mut Ui, screen: Rect) {
        let body_top = TOPBAR_H;
        let body_bottom = screen.bottom();
        let sidebar = Rect::from_min_max(egui::pos2(screen.left(), body_top), egui::pos2(screen.left() + SIDEBAR_W, body_bottom));
        let detail_rect = Rect::from_min_max(egui::pos2(screen.left() + SIDEBAR_W, body_top), egui::pos2(screen.right(), body_bottom));

        /* ---- 侧栏（无独立底板与分割线，直接浮在背景左侧的暗色渐变上） ---- */
        let row_h = 80.0;
        let row_gap = 6.0;
        let n = self.filtered.len();
        let side_content = 24.0 + n as f32 * (row_h + row_gap);
        let side_max = (side_content - sidebar.height()).max(0.0);
        self.sidebar_scroll = self.sidebar_scroll.clamp(0.0, side_max);
        let side_clip = ui.painter().with_clip_rect(sidebar);
        for i in 0..n {
            let g = &self.filtered[i].clone();
            let y = sidebar.top() + 12.0 + i as f32 * (row_h + row_gap) - self.sidebar_scroll;
            let r = Rect::from_min_size(egui::pos2(sidebar.left() + 12.0, y), egui::vec2(sidebar.width() - 24.0, row_h));
            if r.bottom() < sidebar.top() || r.top() > sidebar.bottom() {
                continue;
            }
            let active = i == self.selected;
            let resp = ui.interact(r, ui.id().with(("sb", i)), Sense::click());
            if resp.hovered() {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            }
            let bg = if active {
                ACCENT2
            } else if resp.hovered() {
                Color32::from_rgba_unmultiplied(255, 255, 255, 16)
            } else {
                Color32::TRANSPARENT
            };
            if bg != Color32::TRANSPARENT {
                side_clip.rect_filled(r, CornerRadius::same(10), bg);
            }
            // 封面缩略图 46x64
            let cov_rect = Rect::from_min_size(egui::pos2(r.left() + 8.0, r.center().y - 32.0), egui::vec2(46.0, 64.0));
            let cover_url = backend::get_str(g, "cover");
            let mut drew = false;
            if !cover_url.is_empty() {
                let ctx = ui.ctx().clone();
                if let Some((tid, sz)) = self.images.get(&ctx, cover_url, 92, 128) {
                    side_clip.rect_filled(cov_rect, CornerRadius::same(6), Color32::from_rgb(0x11, 0x16, 0x1f));
                    theme::paint_cover_round(&side_clip, cov_rect, tid, sz, Color32::WHITE, 6);
                    drew = true;
                }
            }
            if !drew {
                side_clip.rect_filled(cov_rect, CornerRadius::same(6), Color32::from_rgb(0x11, 0x16, 0x1f));
                side_clip.text(cov_rect.center(), Align2::CENTER_CENTER, first_char(backend::get_str(g, "name")), bold_font(20.0), Color32::from_rgb(0x3a, 0x46, 0x5e));
            }
            let tx = cov_rect.right() + 10.0;
            let tw = r.right() - tx - 4.0;
            draw_text_clipped(ui, &side_clip, egui::pos2(tx, r.top() + 22.0), tw, backend::get_str(g, "name"), &bold_font(13.5), TEXT);
            let pt = format_playtime(backend::get_i64(g, "playtimeMinutes"));
            let plat = platform_label(backend::get_str(g, "platform"));
            let extra = if pt.is_empty() { plat.to_string() } else { format!("{} · {}", plat, pt) };
            draw_text_clipped(
                ui,
                &side_clip,
                egui::pos2(tx, r.top() + 44.0),
                tw,
                &extra,
                &normal_font(11.0),
                if active { Color32::from_rgb(0xd6, 0xe4, 0xff) } else { MUTED },
            );
            if resp.double_clicked() {
                let id = backend::get_str(g, "id").to_string();
                self.select(i);
                self.launch(&id, None);
            } else if resp.clicked() {
                self.select(i);
            }
        }

        /* ---- 右侧：当前选中游戏的详情页（嵌入式，不含海报图） ---- */
        self.paint_detail_embedded(ui, detail_rect);
    }

    /// 画一张卡片（封面/占位、名称、时长、平台徽标、排序标记、选中/悬停效果），返回交互响应
    fn paint_one_tile(
        &mut self,
        ui: &Ui,
        _clip: &egui::Painter,
        rect: Rect,
        g: &Value,
        index: usize,
        selected: bool,
        clip_rect: &Rect,
    ) -> Response {
        let id = backend::get_str(g, "id").to_string();
        let resp = ui.interact(rect, ui.id().with(("tile", &id)), Sense::click());
        if resp.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        let painter = ui.painter();
        let radius = 14u8;
        // 选中光晕：模糊圆角矩形，内半被卡片盖住，只露出一圈柔和的渐隐外发光
        if selected {
            painter.add(
                egui::epaint::RectShape::filled(
                    rect.expand(1.5),
                    CornerRadius::same(radius + 2),
                    rgba(ACCENT, 230),
                )
                .with_blur_width(18.0),
            );
        }
        let clip_p = painter.with_clip_rect(clip_rect.intersect(rect.expand(16.0)));

        // 背景 + 封面
        let cover_url = backend::get_str(g, "cover");
        let mut drew = false;
        if !cover_url.is_empty() {
            let ctx = ui.ctx().clone();
            if let Some((tid, sz)) = self.images.get(&ctx, cover_url, 360, 540) {
                clip_p.rect_filled(rect, CornerRadius::same(radius), PANEL);
                theme::paint_cover_round(&clip_p, rect, tid, sz, Color32::WHITE, radius);
                drew = true;
            }
        }
        if !drew {
            clip_p.rect_filled(rect, CornerRadius::same(radius), Color32::from_rgb(0x16, 0x1d, 0x2b));
            clip_p.text(
                rect.center(),
                Align2::CENTER_CENTER,
                first_char(backend::get_str(g, "name")),
                bold_font((rect.width() * 0.3).clamp(28.0, 54.0)),
                Color32::from_rgb(0x3a, 0x46, 0x5e),
            );
        }

        // 底部信息渐变
        let meta_h = (rect.height() * 0.30).clamp(44.0, 76.0);
        let meta_rect = Rect::from_min_max(egui::pos2(rect.left(), rect.bottom() - meta_h), rect.max);
        if drew {
            theme::paint_vgradient(&clip_p, meta_rect, rgba(Color32::from_rgb(8, 11, 17), 0), rgba(Color32::from_rgb(8, 11, 17), 238), 12);
        }
        let name = backend::get_str(g, "name");
        let pt = format_playtime(backend::get_i64(g, "playtimeMinutes"));
        let pt_line = if pt.is_empty() {
            String::new()
        } else if backend::get_str(g, "playtimeSource") == "steam" {
            format!("{} · Steam 记录", pt)
        } else {
            pt.clone()
        };
        let name_font = bold_font(13.0);
        let inner_w = rect.width() - 18.0;
        let name_y = if pt_line.is_empty() { rect.bottom() - 14.0 } else { rect.bottom() - 26.0 };
        draw_text_clipped(ui, &clip_p, egui::pos2(rect.left() + 9.0, name_y), inner_w, name, &name_font, TEXT);
        if !pt_line.is_empty() {
            draw_text_clipped(ui, &clip_p, egui::pos2(rect.left() + 9.0, rect.bottom() - 11.0), inner_w, &pt_line, &normal_font(10.0), Color32::from_rgb(0xb9, 0xc8, 0xdd));
        }

        // 排序标记 / 平台徽标
        let rank = if index == 0 && backend::get_i64(g, "lastPlayed") > 0 {
            Some(("最近游玩", Color32::from_rgb(0x3d, 0x9b, 0xff)))
        } else if index > 0 && index < 3 && backend::get_i64(g, "playtime2wks") > 0 {
            Some(("近两周常玩", Color32::from_rgb(0x33, 0xc9, 0x7a)))
        } else if index >= 3 && index < 5 && backend::get_i64(g, "playtimeMinutes") > 0 {
            Some(("最常玩", Color32::from_rgb(0xff, 0x8a, 0x3d)))
        } else {
            None
        };
        let mut badge_y = 8.0;
        if let Some((label, color)) = rank {
            let f = bold_font(9.5);
            let tw = text_size(ui, label, &f).x;
            let r = Rect::from_min_size(egui::pos2(rect.left() + 7.0, rect.top() + 7.0), egui::vec2(tw + 14.0, 18.0));
            clip_p.rect_filled(r, CornerRadius::same(9), color);
            clip_p.text(r.center(), Align2::CENTER_CENTER, label, f, Color32::from_rgb(0x04, 0x12, 0x1f));
            badge_y = 30.0;
        }
        let plat = platform_label(backend::get_str(g, "platform"));
        if !plat.is_empty() {
            let f = normal_font(10.0);
            let tw = text_size(ui, plat, &f).x;
            let r = Rect::from_min_size(egui::pos2(rect.left() + 7.0, rect.top() + badge_y), egui::vec2(tw + 14.0, 18.0));
            clip_p.rect(r, CornerRadius::same(9), rgba(Color32::from_rgb(8, 11, 17), 195), Stroke::new(1.0_f32, BORDER), StrokeKind::Inside);
            clip_p.text(r.center(), Align2::CENTER_CENTER, plat, f, TEXT);
        }
        // 修改器 / 自定义背景小圆点
        if !backend::get_str(g, "trainer").is_empty() {
            clip_p.circle_filled(egui::pos2(rect.right() - 13.0, rect.top() + 14.0), 4.5, ACCENT);
        }
        if backend::get_bool(g, "hasCustomBg", false) {
            clip_p.circle_filled(egui::pos2(rect.right() - 13.0, rect.top() + 28.0), 3.5, Color32::from_rgb(0xff, 0xcf, 0x5b));
        }

        // 边框
        let border = if selected {
            Stroke::new(2.0_f32, ACCENT)
        } else if resp.hovered() {
            Stroke::new(1.5_f32, rgba(ACCENT, 150))
        } else {
            Stroke::new(1.0_f32, rgba(Color32::BLACK, 60))
        };
        clip_p.rect_stroke(rect, CornerRadius::same(radius), border, StrokeKind::Inside);
        if resp.hovered() && !selected {
            clip_p.rect_stroke(rect.expand(1.0), CornerRadius::same(radius + 1), Stroke::new(2.0_f32, rgba(ACCENT, 40)), StrokeKind::Outside);
        }
        resp
    }

    /* ----------------------------- 详情页 ----------------------------- */

    pub fn paint_detail(&mut self, ui: &mut Ui) {
        let Some(detail_id) = self.detail_id.clone() else { return };
        let Some(g) = self.game_by_id(&detail_id).cloned() else {
            self.close_detail();
            return;
        };
        let screen = ui.max_rect();
        self.paint_detail_view(ui, screen, &g, false);
    }

    /// 桌面模式右侧常驻详情：始终展示当前选中的游戏（嵌入式，不显示竖版海报图）
    pub fn paint_detail_embedded(&mut self, ui: &mut Ui, area: Rect) {
        let Some(g) = self.selected_game().cloned() else {
            ui.painter().rect_filled(area, 0, BG);
            return;
        };
        self.paint_detail_view(ui, area, &g, true);
    }

    /// 大屏模式全屏详情：左下角「游戏名 + 海报（两行）」，右下角「游戏时间 + 启动按钮（两行，游戏时间无底透明）」
    fn paint_bigscreen_detail(&mut self, ui: &mut Ui, area: Rect, g: &Value) {
        let (w, h) = (area.width(), area.height());
        let game_id = backend::get_str(g, "id").to_string();

        let bg_url = {
            let b = backend::get_str(g, "background");
            if !b.is_empty() { b.to_string() } else { backend::get_str(g, "cover").to_string() }
        };
        self.paint_background(ui, area, &bg_url);
        let p = ui.painter().with_clip_rect(area);
        // 不加任何黑色半透明压暗块（会形成生硬的暗色矩形带）：文字可读性完全靠柔和投影/按钮自身底色

        // 关闭按钮
        let close_rect = Rect::from_min_size(egui::pos2(area.right() - 22.0 - 42.0, area.top() + 18.0), egui::vec2(42.0, 42.0));
        let close_resp = ui.interact(close_rect, ui.id().with("detail_close"), Sense::click());
        if close_resp.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        let close_fill = if close_resp.hovered() { rgba(Color32::WHITE, 56) } else { rgba(Color32::from_rgb(8, 11, 17), 120) };
        p.rect(close_rect, CornerRadius::same(21), close_fill, Stroke::new(1.0_f32, rgba(Color32::WHITE, 60)), StrokeKind::Inside);
        p.text(close_rect.center(), Align2::CENTER_CENTER, "✕", normal_font(17.0), Color32::WHITE);
        if close_resp.clicked() {
            self.close_detail();
            return;
        }

        // 大屏全屏按高度等比缩放（1080p 基准，适配 2K / 4K）
        let sc = (h / 1080.0).clamp(0.78, 1.35);
        let margin_x = (w * 0.05).clamp(36.0, 96.0);
        let margin_bottom = (h * 0.05).clamp(28.0, 64.0);
        let bottom_y = area.bottom() - margin_bottom;

        /* ---------- 左下角：游戏名（上） + 海报（下），左对齐 ---------- */
        let title = backend::get_str(g, "name").to_string();
        let title_font = bold_font(if title.chars().count() > 14 { 40.0 * sc } else { 54.0 * sc });
        let left_col_w = (w * 0.42).clamp(280.0, 760.0);
        // 注意：必须用 PLACEHOLDER 颜色布局，随后 p.galley(pos, galley, color) 才能按传入颜色（描边/投影/白字）重着色
        let title_gal = wrap_galley(ui, &title, &title_font, Color32::PLACEHOLDER, left_col_w);
        let poster_h = (h * 0.3).clamp(160.0, 400.0);
        let poster_w = poster_h * 0.7;
        let title_gap = 16.0 * sc;
        let block_h = title_gal.size().y + title_gap + poster_h;
        let block_top = bottom_y - block_h;

        // 标题：8 向深色描边 + 柔影，亮色背景上同样清晰（无底板）
        let title_pos = egui::pos2(area.left() + margin_x, block_top);
        let halo = rgba(Color32::from_rgb(4, 7, 12), 185);
        paint_galley_outlined(&p, title_pos, &title_gal, Color32::WHITE, halo, (1.8 * sc).max(1.2));

        // 海报（圆角 + 柔光阴影 + 细边）
        let poster_rect = Rect::from_min_size(egui::pos2(area.left() + margin_x, block_top + title_gal.size().y + title_gap), egui::vec2(poster_w, poster_h));
        let p_rad = (16.0 * sc) as u8;
        p.add(egui::epaint::RectShape::filled(poster_rect.translate(egui::vec2(0.0, 10.0 * sc)).expand(3.0), CornerRadius::same(p_rad + 4), rgba(Color32::BLACK, 125)).with_blur_width(24.0 * sc));
        let cover_url = backend::get_str(g, "cover").to_string();
        let mut poster_drawn = false;
        if !cover_url.is_empty() {
            let ctx = ui.ctx().clone();
            if let Some((tid, sz)) = self.images.get(&ctx, &cover_url, 460, 660) {
                p.rect_filled(poster_rect, CornerRadius::same(p_rad), Color32::from_rgb(0x11, 0x16, 0x1f));
                theme::paint_cover_round(&p, poster_rect, tid, sz, Color32::WHITE, p_rad);
                poster_drawn = true;
            }
        }
        if !poster_drawn {
            p.rect_filled(poster_rect, CornerRadius::same(p_rad), Color32::from_rgb(0x13, 0x19, 0x24));
            p.text(poster_rect.center(), Align2::CENTER_CENTER, first_char(backend::get_str(g, "name")), bold_font(76.0 * sc), Color32::from_rgb(0x2e, 0x3a, 0x52));
        }
        p.rect_stroke(poster_rect, CornerRadius::same(p_rad), Stroke::new(1.0_f32, rgba(Color32::WHITE, 46)), StrokeKind::Inside);

        /* ---------- 右下角：游戏时间（上，透明无底板） + 启动按钮（下），右对齐 ---------- */
        let pt_min = backend::get_i64(g, "playtimeMinutes");
        let pt_txt = if pt_min > 0 { format_playtime(pt_min) } else { "尚未游玩".into() };
        let pt_empty = pt_min <= 0;
        let pt_font = bold_font(if pt_empty { 36.0 * sc } else { 44.0 * sc });
        let pt_h = text_size(ui, &pt_txt, &pt_font).y.max(48.0 * sc);

        let btn_w = (340.0 * sc).min((w * 0.34).max(220.0));
        let btn_h = 72.0 * sc;
        let row_gap = 18.0 * sc;
        let right_x = area.right() - margin_x;
        let btn = Rect::from_min_max(egui::pos2(right_x - btn_w, bottom_y - btn_h), egui::pos2(right_x, bottom_y));
        let pt_center_y = btn.top() - row_gap - pt_h * 0.5;

        // 游戏时间：完全透明底，白色文字 + 8 向深色描边 + 柔影，无任何暗色矩形遮罩
        let pt_pos = egui::pos2(right_x, pt_center_y);
        let pt_fill = if pt_empty { rgba(Color32::WHITE, 215) } else { Color32::WHITE };
        paint_text_outlined(&p, pt_pos, Align2::RIGHT_CENTER, &pt_txt, pt_font, pt_fill, rgba(Color32::from_rgb(4, 7, 12), 185), (1.6 * sc).max(1.1));

        // 启动按钮
        let resp = ui.interact(btn, ui.id().with("bigscreen_launch"), Sense::click());
        if resp.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        let hovered = resp.hovered() || resp.has_focus();
        let rad = CornerRadius::same((btn_h * 0.5) as u8);
        // 外发光 + 渐变高光叠层
        p.add(egui::epaint::RectShape::filled(btn.expand(2.0), CornerRadius::same((btn_h * 0.5) as u8 + 2), rgba(ACCENT, if hovered { 130 } else { 80 })).with_blur_width(26.0 * sc));
        p.rect_filled(btn, rad, if hovered { lighten(ACCENT2, 0.14) } else { ACCENT2 });
        let hl = Rect::from_min_max(egui::pos2(btn.left() + 6.0, btn.top() + 4.0), egui::pos2(btn.right() - 6.0, btn.center().y));
        let right_c = if hovered { lighten(ACCENT, 0.18) } else { Color32::from_rgb(0x2e, 0x8b, 0xff) };
        p.add(egui::epaint::RectShape::filled(hl, CornerRadius::same((btn_h * 0.42) as u8), rgba(right_c, 120)).with_blur_width(10.0));
        p.rect_stroke(btn, rad, Stroke::new(1.2_f32, rgba(Color32::WHITE, if hovered { 130 } else { 70 })), StrokeKind::Inside);
        p.text(btn.center(), Align2::CENTER_CENTER, "▶  启动游戏", bold_font(25.0 * sc), Color32::WHITE);
        if resp.clicked() {
            self.launch(&game_id, None);
            self.close_detail();
            return;
        }
    }

    fn paint_detail_view(&mut self, ui: &mut Ui, area: Rect, g: &Value, embedded: bool) {
        if !embedded {
            self.paint_bigscreen_detail(ui, area, g);
            return;
        }
        let (w, h) = (area.width(), area.height());
        let game_id = backend::get_str(g, "id").to_string();

        // 背景（background 优先，缺则 cover）
        let bg_url = {
            let b = backend::get_str(g, "background");
            if !b.is_empty() { b.to_string() } else { backend::get_str(g, "cover").to_string() }
        };
        // 背景与压暗渐变：大屏详情自己铺满；嵌入式详情复用桌面模式已铺满全窗口的背景与渐变
        if !embedded {
            self.paint_background(ui, area, &bg_url);
        }
        let p = ui.painter().with_clip_rect(area);
        if !embedded {
            theme::paint_vgradient(&p, Rect::from_min_size(area.min, egui::vec2(w, 96.0)), rgba(Color32::BLACK, 130), rgba(Color32::BLACK, 0), 12);
            theme::paint_vgradient(
                &p,
                Rect::from_min_max(egui::pos2(area.left(), area.bottom() - h * 0.72), area.max),
                rgba(Color32::BLACK, 0),
                rgba(Color32::BLACK, 170),
                18,
            );
        }

        // 关闭按钮（仅大屏全屏详情用）
        if !embedded {
            let close_rect = Rect::from_min_size(egui::pos2(area.right() - 22.0 - 42.0, area.top() + 18.0), egui::vec2(42.0, 42.0));
            let resp = ui.interact(close_rect, ui.id().with("detail_close"), Sense::click());
            if resp.hovered() {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            }
            let fill = if resp.hovered() { rgba(Color32::WHITE, 50) } else { rgba(Color32::WHITE, 20) };
            p.rect(close_rect, CornerRadius::same(21), fill, Stroke::new(1.0_f32, rgba(Color32::WHITE, 60)), StrokeKind::Inside);
            p.text(close_rect.center(), Align2::CENTER_CENTER, "✕", normal_font(17.0), Color32::WHITE);
            if resp.clicked() {
                self.close_detail();
                return;
            }
        }

        let body_bottom = area.bottom() - if embedded { 36.0 } else { 64.0 };
        let (col_x, col_w);
        if embedded {
            // 嵌入式：不放竖版海报图，信息列从右侧区域左内边距开始
            col_x = area.left() + 52.0;
            col_w = (w - 104.0).max(320.0);
        } else {
            // 海报
            let poster_w = 280.0f32.min(w * 0.24);
            let poster_h = poster_w * (400.0 / 280.0);
            let poster_rect = Rect::from_min_size(egui::pos2(area.left() + 64.0, body_bottom - poster_h), egui::vec2(poster_w, poster_h));
            let mut poster_drawn = false;
            let cover_url = backend::get_str(g, "cover").to_string();
            if !cover_url.is_empty() {
                let ctx = ui.ctx().clone();
                if let Some((tid, sz)) = self.images.get(&ctx, &cover_url, 420, 600) {
                    p.rect_filled(poster_rect, CornerRadius::same(16), Color32::from_rgb(0x11, 0x16, 0x1f));
                    theme::paint_cover_round(&p, poster_rect, tid, sz, Color32::WHITE, 16);
                    poster_drawn = true;
                }
            }
            if !poster_drawn {
                p.rect_filled(poster_rect, CornerRadius::same(16), Color32::from_rgb(0x11, 0x16, 0x1f));
                p.text(poster_rect.center(), Align2::CENTER_CENTER, first_char(backend::get_str(g, "name")), bold_font(86.0), Color32::from_rgb(0x2a, 0x34, 0x47));
            }
            p.rect_stroke(poster_rect, CornerRadius::same(16), Stroke::new(1.0_f32, rgba(Color32::WHITE, 24)), StrokeKind::Inside);
            col_x = poster_rect.right() + 38.0;
            col_w = (area.right() - 64.0 - col_x).max(320.0);
        }
        let avail_top = area.top() + 20.0;
        let avail_h = (body_bottom - avail_top).max(200.0);

        // 文字测量
        let platform_txt = platform_label(backend::get_str(&g, "platform")).to_uppercase();
        let title = backend::get_str(&g, "name").to_string();
        let title_font = bold_font(if w < 1100.0 { 44.0 } else { 54.0 });
        let title_gal = wrap_galley(ui, &title, &title_font, Color32::PLACEHOLDER, col_w);

        let mut tags: Vec<String> = Vec::new();
        if !backend::get_str(&g, "trainer").is_empty() {
            tags.push("已绑定修改器".into());
        }
        if backend::get_bool(&g, "hasCustomBg", false) {
            tags.push("自定义背景".into());
        }
        if backend::get_bool(&g, "hasCustomCover", false) {
            tags.push("自定义封面".into());
        }
        let appid = backend::get_str(&g, "appid").to_string();
        if !appid.is_empty() {
            tags.push(format!("Steam 资料 #{}", appid));
        }
        let tags_txt = tags.join("  ·  ");

        let mut stats: Vec<String> = Vec::new();
        let pt_min = backend::get_i64(&g, "playtimeMinutes");
        if pt_min > 0 {
            let pt = format_playtime(pt_min);
            let src = if backend::get_str(&g, "playtimeSource") == "steam" { "（Steam 记录）" } else { "（本地统计）" };
            stats.push(format!("{}{}", pt, src));
        }
        let lp = format_last_played(backend::get_i64(&g, "lastPlayed"));
        if !lp.is_empty() {
            stats.push(lp);
        }
        if !backend::get_str(&g, "audioDevice").is_empty() {
            stats.push("已指定音频输出通道".into());
        }
        let stats_txt = stats.join("  ·  ");

        // 手柄支持
        let ctrl_level = backend::get_str(&g, "controllerSupport").to_string();
        let show_ctrl = !appid.is_empty() && appid.chars().all(|c| c.is_ascii_digit());
        let ctrl_label = match ctrl_level.as_str() {
            "full" => "完整手柄支持",
            "partial" => "部分手柄支持",
            "none" => "不支持手柄",
            _ => "手柄支持检测中…",
        };

        let install_path = backend::get_str(&g, "installPath").to_string();
        let exe_path = backend::get_str(&g, "executable").to_string();
        let path_txt = if !install_path.is_empty() {
            format!("安装目录：{}", install_path)
        } else if !exe_path.is_empty() {
            format!("可执行：{}", exe_path)
        } else {
            String::new()
        };
        let path_font = normal_font(12.5);
        let path_gal = if path_txt.is_empty() { None } else { Some(wrap_galley(ui, &path_txt, &path_font, Color32::from_rgb(0xdb, 0xe4, 0xf2), col_w)) };

        // 按钮行
        let actions: Vec<(&str, BtnKind)> = if backend::get_str(&g, "platform") == "manual" {
            vec![
                ("▶ 启动游戏", BtnKind::Primary),
                ("管理", BtnKind::Normal),
                ("存档", BtnKind::Normal),
                ("目录", BtnKind::Normal),
                ("截图", BtnKind::Normal),
                ("隐藏", BtnKind::Danger),
                ("移除", BtnKind::Danger),
            ]
        } else {
            vec![
                ("▶ 启动游戏", BtnKind::Primary),
                ("管理", BtnKind::Normal),
                ("存档", BtnKind::Normal),
                ("目录", BtnKind::Normal),
                ("截图", BtnKind::Normal),
                ("隐藏", BtnKind::Danger),
            ]
        };
        let action_font = normal_font(15.0);
        let action_h = 46.0;
        let mut action_widths: Vec<f32> = actions.iter().map(|(l, _)| text_size(ui, l, &action_font).x + 34.0).collect();
        // 超出列宽时整体缩小内边距
        let total_action_w: f32 = action_widths.iter().sum::<f32>() + 12.0 * (actions.len() as f32 - 1.0);
        if total_action_w > col_w && !action_widths.is_empty() {
            let shrink = (total_action_w - col_w) / actions.len() as f32;
            for aw in action_widths.iter_mut() {
                *aw = (*aw - shrink).max(56.0);
            }
        }

        // DLC 状态
        let dlc = &self.dlc;
        let dlc_loading = dlc.loading;
        let dlc_data = dlc.data.clone();
        let dlc_err = dlc.error.clone();
        let dlc_open = dlc.open;
        let dlc_summary = if dlc_loading {
            "读取中…".to_string()
        } else if let Some(data) = &dlc_data {
            if !backend::get_bool(data, "supported", false) {
                "不支持自动检测".into()
            } else {
                let items = data.get("items").and_then(|v| v.as_array()).cloned().unwrap_or_default();
                if items.is_empty() {
                    "暂无数据".into()
                } else {
                    let word = if backend::get_str(data, "source") == "steam-appid" { "已有" } else { "已装" };
                    let n = items.iter().filter(|x| backend::get_bool(x, "installed", false)).count();
                    format!("{} {}/{}", word, n, items.len())
                }
            }
        } else if !dlc_err.is_empty() {
            "查询失败".into()
        } else {
            String::new()
        };

        // ---- 先计算固定高度，反推 DLC 列表可用高度 ----
        let gap = 11.0;
        let ctrl_h = if show_ctrl { 26.0 } else { 0.0 };
        let guides_h = 16.0 + 6.0 + 38.0;
        let mut fixed_h = 16.0 // platform
            + title_gal.size().y
            + 16.0 // tags
            + 16.0 // stats
            + ctrl_h
            + path_gal.as_ref().map(|gl| gl.size().y).unwrap_or(0.0)
            + action_h
            + guides_h
            + 40.0; // dlc head
        fixed_h += gap * 8.0; // 9 个块之间的间距（dlc body 额外算）
        let dlc_body_fixed = 24.0 + 18.0 + 8.0 + 8.0 + 38.0; // padding + 状态行 + 间距 + 在线搜索按钮
        let list_h_avail = if dlc_open {
            (avail_h - fixed_h - dlc_body_fixed - 12.0).clamp(32.0, 200.0)
        } else {
            0.0
        };
        let total_h = fixed_h + if dlc_open { dlc_body_fixed + list_h_avail + 12.0 } else { 0.0 };
        let mut y = (body_bottom - total_h).max(avail_top);

        // ---- 逐块绘制 ----
        if !platform_txt.is_empty() {
            p.text(egui::pos2(col_x, y + 8.0), Align2::LEFT_CENTER, &platform_txt, normal_font(12.5), Color32::from_rgb(0x8f, 0xc0, 0xff));
        }
        y += 16.0 + gap;

        // 桌面嵌入式详情标题：同样加淡描边 + 柔影，背景偏亮时也清晰
        paint_galley_outlined(&p, egui::pos2(col_x, y), &title_gal, Color32::WHITE, rgba(Color32::from_rgb(4, 7, 12), 150), 1.2);
        y += title_gal.size().y + gap;

        if !tags_txt.is_empty() {
            draw_text_clipped(ui, &p, egui::pos2(col_x, y + 8.0), col_w, &tags_txt, &normal_font(12.5), Color32::from_rgb(0xee, 0xf3, 0xfb));
        }
        y += 16.0 + gap;

        if !stats_txt.is_empty() {
            draw_text_clipped(ui, &p, egui::pos2(col_x, y + 8.0), col_w, &stats_txt, &bold_font(12.5), Color32::from_rgb(0xee, 0xf3, 0xfb));
        }
        y += 16.0 + gap;

        if show_ctrl {
            let (fill, fg, border) = match ctrl_level.as_str() {
                "full" => (rgba(Color32::from_rgb(46, 160, 67), 56), Color32::from_rgb(0x6e, 0xe7, 0x87), rgba(Color32::from_rgb(46, 160, 67), 128)),
                "partial" => (rgba(Color32::from_rgb(214, 158, 46), 56), Color32::from_rgb(0xff, 0xd4, 0x79), rgba(Color32::from_rgb(214, 158, 46), 128)),
                "none" => (rgba(Color32::from_rgb(120, 130, 145), 56), Color32::from_rgb(0xc2, 0xca, 0xd6), rgba(Color32::from_rgb(120, 130, 145), 128)),
                _ => (rgba(Color32::from_rgb(80, 120, 200), 46), Color32::from_rgb(0x9f, 0xb6, 0xe0), rgba(Color32::from_rgb(80, 120, 200), 102)),
            };
            let f = bold_font(11.5);
            let tw = text_size(ui, ctrl_label, &f).x;
            let pill = Rect::from_min_size(egui::pos2(col_x, y + 2.0), egui::vec2(tw + 24.0, 22.0));
            p.rect(pill, CornerRadius::same(11), fill, Stroke::new(1.0_f32, border), StrokeKind::Inside);
            p.text(pill.center(), Align2::CENTER_CENTER, ctrl_label, f, fg);
        }
        y += ctrl_h + gap;

        if let Some(gl) = path_gal {
            let gh = gl.size().y;
            p.galley(egui::pos2(col_x, y), gl, Color32::from_rgb(0xdb, 0xe4, 0xf2));
            y += gh + gap;
        }

        // 操作按钮
        {
            let mut bx = col_x;
            for (idx, (label, kind)) in actions.iter().enumerate() {
                let aw = action_widths[idx];
                let r = Rect::from_min_size(egui::pos2(bx, y), egui::vec2(aw, action_h));
                bx += aw + 12.0;
                let focused = self.detail_focus == idx;
                let resp = ui.interact(r, ui.id().with(("detail_act", idx)), Sense::click());
                if resp.hovered() {
                    ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                    if self.detail_focus != idx {
                        // 悬停同步焦点（与原版一致）
                    }
                }
                let (mut fill, mut stroke, mut color) = match kind {
                    BtnKind::Primary => (ACCENT2, Stroke::new(1.0_f32, ACCENT2), Color32::WHITE),
                    BtnKind::Danger => (Color32::from_rgba_unmultiplied(10, 14, 21, 165), Stroke::new(1.0_f32, rgba(Color32::WHITE, 80)), Color32::WHITE),
                    _ => (Color32::from_rgba_unmultiplied(10, 14, 21, 165), Stroke::new(1.0_f32, rgba(Color32::WHITE, 80)), Color32::WHITE),
                };
                if resp.hovered() {
                    match kind {
                        BtnKind::Primary => fill = Color32::from_rgb(0x2a, 0x7d, 0xff),
                        BtnKind::Danger => {
                            fill = Color32::from_rgba_unmultiplied(10, 14, 21, 220);
                            stroke = Stroke::new(1.0_f32, DANGER);
                            color = DANGER;
                        }
                        _ => fill = Color32::from_rgba_unmultiplied(10, 14, 21, 225),
                    }
                }
                if focused {
                    stroke = Stroke::new(1.0_f32, ACCENT);
                    if matches!(kind, BtnKind::Primary) {
                        fill = Color32::from_rgb(0x2a, 0x7d, 0xff);
                    } else {
                        fill = Color32::from_rgba_unmultiplied(10, 14, 21, 225);
                    }
                }
                p.rect(r, CornerRadius::same(12), fill, stroke, StrokeKind::Inside);
                if focused {
                    p.rect_stroke(r.expand(2.0), CornerRadius::same(14), Stroke::new(2.5_f32, rgba(ACCENT, 170)), StrokeKind::Outside);
                }
                p.text(r.center(), Align2::CENTER_CENTER, *label, action_font.clone(), color);
                if resp.clicked() {
                    self.activate_detail_action(idx);
                    return;
                }
            }
        }
        y += action_h + gap;

        // 游戏攻略
        {
            p.text(egui::pos2(col_x, y + 8.0), Align2::LEFT_CENTER, "游戏攻略（浏览器打开）", normal_font(11.5), Color32::from_rgb(0x9f, 0xb6, 0xe0));
            y += 16.0 + 6.0;
            let guides = [("图文攻略", "text"), ("视频攻略", "video"), ("豆包答疑", "ai")];
            let f = normal_font(14.0);
            let mut bx = col_x;
            for (label, kind) in guides {
                let bw = text_size(ui, label, &f).x + 32.0;
                let r = Rect::from_min_size(egui::pos2(bx, y), egui::vec2(bw, 38.0));
                bx += bw + 12.0;
                if draw_button_state(ui, r, label, BtnKind::Transparent, false, true, &f) {
                    let name = backend::get_str(&g, "name").to_string();
                    backend::open_external(&guide_url(kind, &name));
                }
            }
            y += 38.0 + gap;
        }

        // DLC 头部
        {
            let f = normal_font(14.5);
            let label = "DLC 管理";
            let sum_font = normal_font(12.0);
            let tw = text_size(ui, label, &f).x;
            let sw = if dlc_summary.is_empty() { 0.0 } else { text_size(ui, &dlc_summary, &sum_font).x };
            let toggle_w = 16.0 + tw + 10.0 + sw + 18.0 + 15.0;
            let r = Rect::from_min_size(egui::pos2(col_x, y), egui::vec2(toggle_w, 40.0));
            let resp = ui.interact(r, ui.id().with("dlc_toggle"), Sense::click());
            if resp.hovered() {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            }
            let (fill, stroke) = if resp.hovered() {
                (Color32::from_rgba_unmultiplied(10, 14, 21, 220), Stroke::new(1.0_f32, ACCENT2))
            } else {
                (Color32::from_rgba_unmultiplied(10, 14, 21, 160), Stroke::new(1.0_f32, rgba(Color32::WHITE, 80)))
            };
            p.rect(r, CornerRadius::same(12), fill, stroke, StrokeKind::Inside);
            p.text(egui::pos2(r.left() + 16.0, r.center().y), Align2::LEFT_CENTER, label, f.clone(), Color32::WHITE);
            if !dlc_summary.is_empty() {
                p.text(egui::pos2(r.left() + 16.0 + tw + 10.0, r.center().y), Align2::LEFT_CENTER, &dlc_summary, sum_font.clone(), Color32::from_rgb(0x9f, 0xb6, 0xe0));
            }
            p.text(egui::pos2(r.right() - 14.0, r.center().y), Align2::CENTER_CENTER, if dlc_open { "▴" } else { "▾" }, normal_font(11.0), rgba(Color32::WHITE, 220));
            if resp.clicked() {
                self.dlc.open = !self.dlc.open;
                self.dlc_scroll = 0.0;
            }
            // 更新按钮
            let refresh_label = "更新";
            let rw = text_size(ui, refresh_label, &f).x + 30.0;
            let rr = Rect::from_min_size(egui::pos2(r.right() + 8.0, y), egui::vec2(rw, 40.0));
            if draw_button_state(ui, rr, refresh_label, BtnKind::Transparent, false, !dlc_loading, &f) {
                self.dlc.seq += 1;
                let seq = self.dlc.seq;
                self.dlc.open = true;
                self.dlc.loading = true;
                self.dlc.data = None;
                self.dlc.error.clear();
                self.dlc_scroll = 0.0;
                self.backend.dlc_async(game_id.clone(), true, seq);
            }
        }
        y += 40.0 + gap;

        // DLC 明细
        if dlc_open {
            let body_rect = Rect::from_min_size(egui::pos2(col_x, y), egui::vec2(col_w.min(700.0), dlc_body_fixed + list_h_avail));
            p.rect(body_rect, CornerRadius::same(12), Color32::from_rgba_unmultiplied(8, 11, 18, 170), Stroke::new(1.0_f32, rgba(Color32::WHITE, 36)), StrokeKind::Inside);
            let mut by = y + 12.0;
            let status_txt: String;
            let mut items: Vec<Value> = Vec::new();
            let mut word = "已装".to_string();
            let mut own_label = false;
            if dlc_loading {
                status_txt = "正在联网更新 DLC 资料…".into();
            } else if !dlc_err.is_empty() {
                status_txt = format!("DLC 查询失败：{}", dlc_err);
            } else if let Some(data) = &dlc_data {
                if !backend::get_bool(data, "ok", false) {
                    status_txt = backend::get_str(data, "message").to_string();
                } else if !backend::get_bool(data, "supported", false) {
                    let note = backend::get_str(data, "note");
                    status_txt = format!("{}。", if note.is_empty() { "该平台不支持自动检测" } else { note });
                } else {
                    items = data.get("items").and_then(|v| v.as_array()).cloned().unwrap_or_default();
                    own_label = backend::get_str(data, "source") == "steam-appid";
                    word = if own_label { "已有".into() } else { "已装".into() };
                    if items.is_empty() {
                        let note = backend::get_str(data, "note");
                        status_txt = if note.is_empty() { "未检测到该游戏的 DLC".into() } else { note.to_string() };
                    } else {
                        let n = items.iter().filter(|x| backend::get_bool(x, "installed", false)).count();
                        let age = if backend::get_bool(data, "cached", false) { dlc_age_text(backend::get_i64(data, "ts")) } else { String::new() };
                        let note = backend::get_str(data, "note");
                        status_txt = format!(
                            "共 {} 项 · 已标记 {} 项（{}{}）{}",
                            items.len(),
                            n,
                            if backend::get_bool(data, "cached", false) { "本地缓存" } else { "刚联网更新" },
                            if age.is_empty() { String::new() } else { format!(" · {}", age) },
                            if note.is_empty() { String::new() } else { format!(" {}", note) }
                        );
                    }
                }
            } else {
                status_txt = "正在读取 DLC 资料…".into();
            }
            let status_gal = wrap_galley(ui, &status_txt, &normal_font(12.5), Color32::from_rgb(0xdb, 0xe4, 0xf2), body_rect.width() - 28.0);
            p.galley(egui::pos2(body_rect.left() + 14.0, by), status_gal.clone(), Color32::from_rgb(0xdb, 0xe4, 0xf2));
            by += 18.0 + 8.0;

            // 列表（可滚动）
            if !items.is_empty() && list_h_avail > 10.0 {
                let list_rect = Rect::from_min_size(egui::pos2(body_rect.left() + 10.0, by), egui::vec2(body_rect.width() - 20.0, list_h_avail));
                // 滚轮滚动
                let ptr = ui.ctx().pointer_hover_pos();
                if let Some(pos) = ptr {
                    if list_rect.contains(pos) {
                        let dy = ui.ctx().input(|i| i.smooth_scroll_delta.y);
                        if dy != 0.0 {
                            self.dlc_scroll = (self.dlc_scroll - dy * 0.6).max(0.0);
                        }
                    }
                }
                let row_h = 28.0;
                let content_h = items.len() as f32 * row_h;
                let max_s = (content_h - list_h_avail).max(0.0);
                self.dlc_scroll = self.dlc_scroll.clamp(0.0, max_s);
                let list_clip = ui.painter().with_clip_rect(list_rect);
                for (ii, it) in items.iter().enumerate() {
                    let ry = list_rect.top() + ii as f32 * row_h - self.dlc_scroll;
                    if ry + row_h < list_rect.top() || ry > list_rect.bottom() {
                        continue;
                    }
                    let row_rect = Rect::from_min_size(egui::pos2(list_rect.left(), ry), egui::vec2(list_rect.width(), row_h));
                    let installed = backend::get_bool(it, "installed", false);
                    let chk_rect = Rect::from_min_size(egui::pos2(row_rect.left() + 2.0, ry + 6.0), egui::vec2(18.0, 18.0));
                    if draw_checkbox(ui, chk_rect, installed) {
                        let appid_key = backend::get_str(it, "appid").to_string();
                        let new_val = !installed;
                        self.backend.dlc_set_manual(&game_id, &appid_key, new_val);
                        if let Some(data) = self.dlc.data.as_mut() {
                            if let Some(arr) = data.get_mut("items").and_then(|v| v.as_array_mut()) {
                                if let Some(target) = arr.iter_mut().find(|x| backend::get_str(x, "appid") == appid_key) {
                                    target["installed"] = serde_json::json!(new_val);
                                }
                            }
                        }
                    }
                    let dlc_name = backend::get_str(it, "name");
                    let shown = if dlc_name.is_empty() { format!("DLC #{}", backend::get_str(it, "appid")) } else { dlc_name.to_string() };
                    draw_text_clipped(ui, &list_clip, egui::pos2(row_rect.left() + 28.0, ry + 14.0), row_rect.width() - 28.0 - 56.0, &shown, &normal_font(13.5), Color32::from_rgb(0xea, 0xf0, 0xfb));
                    let badge = if installed { word.clone() } else if own_label { "未有".to_string() } else { "未装".to_string() };
                    let bcolor = if installed { Color32::from_rgb(0x7e, 0xe7, 0x87) } else { Color32::from_rgb(0xff, 0x9b, 0x9b) };
                    list_clip.text(egui::pos2(row_rect.right() - 4.0, ry + 14.0), Align2::RIGHT_CENTER, &badge, normal_font(11.5), bcolor);
                }
            }
            by += list_h_avail + 8.0;

            // 在线搜索按钮
            let search_label = "在线搜索 DLC";
            let f = normal_font(14.0);
            let bw = text_size(ui, search_label, &f).x + 32.0;
            let sr = Rect::from_min_size(egui::pos2(body_rect.left() + 14.0, by), egui::vec2(bw, 38.0));
            if draw_button_state(ui, sr, search_label, BtnKind::Transparent, false, true, &f) {
                let name = backend::get_str(&g, "name").to_string();
                backend::open_external(&crate::dlc::dlc_search_url(&name));
            }
        }
    }

    /* ----------------------------- 屏保 ----------------------------- */

    pub fn paint_screensaver(&mut self, ui: &mut Ui) {
        let screen = ui.max_rect();
        let p = ui.painter().clone();
        p.rect_filled(screen, 0, Color32::from_rgb(0x05, 0x07, 0x0c));
        let list = self.screensaver_list();
        let mut no_img = false;
        if list.is_empty() {
            no_img = true;
        } else {
            let idx = self.ss_idx % list.len();
            let (url, name, _) = &list[idx];
            let ctx = ui.ctx().clone();
            let mut drew = false;
            if let Some((tid, sz)) = self.images.get(&ctx, url, 1920, 1080) {
                theme::paint_cover(&p, screen, tid, sz, Color32::WHITE);
                drew = true;
            }
            if !drew {
                no_img = true;
            }
            theme::paint_vgradient(
                &p,
                Rect::from_min_max(egui::pos2(screen.left(), screen.bottom() - screen.height() * 0.45), screen.max),
                rgba(Color32::BLACK, 0),
                rgba(Color32::BLACK, 190),
                16,
            );
            // 名称 + 时钟（左下 7% / 9%）
            if !name.is_empty() {
                let name_font = bold_font(30.0);
                p.text(egui::pos2(screen.left() + screen.width() * 0.07, screen.bottom() - screen.height() * 0.09 - 34.0), Align2::LEFT_CENTER, name, name_font, Color32::WHITE);
            }
            let clock = chrono::Local::now().format("%H:%M").to_string();
            p.text(
                egui::pos2(screen.left() + screen.width() * 0.07, screen.bottom() - screen.height() * 0.09 - 2.0),
                Align2::LEFT_CENTER,
                clock,
                normal_font(16.0),
                rgba(Color32::WHITE, 210),
            );
        }
        if no_img {
            p.text(screen.center(), Align2::CENTER_CENTER, "暂无游戏背景图", normal_font(20.0), rgba(Color32::WHITE, 150));
        }
        p.text(
            egui::pos2(screen.right() - 28.0, screen.bottom() - 24.0),
            Align2::RIGHT_BOTTOM,
            "移动鼠标或按任意键退出屏保",
            normal_font(12.0),
            rgba(Color32::WHITE, 128),
        );
    }

    /* ----------------------------- 电源菜单 ----------------------------- */

    pub fn paint_power_menu(&mut self, ui: &mut Ui) {
        let screen = ui.max_rect();
        let p = ui.painter().clone();
        p.rect_filled(screen, 0, rgba(Color32::from_rgb(4, 7, 12), 155));

        let card_w = 430.0f32.min(screen.width() - 48.0);
        let card_h = 406.0;
        let card = Rect::from_center_size(screen.center(), egui::vec2(card_w, card_h));
        // 阴影 + 卡片
        p.rect_filled(card.translate(egui::vec2(0.0, 12.0)).expand(6.0), CornerRadius::same(24), rgba(Color32::BLACK, 90));
        p.rect_filled(card, CornerRadius::same(20), Color32::from_rgb(0x1a, 0x22, 0x33));
        p.rect_stroke(card, CornerRadius::same(20), Stroke::new(1.0_f32, rgba(Color32::WHITE, 28)), StrokeKind::Inside);

        let inner = card.shrink2(egui::vec2(20.0, 20.0));
        p.text(egui::pos2(inner.left() + 4.0, inner.top() + 8.0), Align2::LEFT_CENTER, "电源", bold_font(17.0), TEXT);
        p.text(egui::pos2(inner.left() + 54.0, inner.top() + 10.0), Align2::LEFT_CENTER, "选择要执行的操作", normal_font(11.5), MUTED);

        // 重启图标：手动画一个带箭头的圆弧（字体符号里没有合适的刷新箭头）
        fn paint_restart_icon(p: &egui::Painter, c: egui::Pos2, r: f32, color: Color32) {
            use std::f32::consts::TAU;
            let a0 = -2.1_f32;
            let a1 = 3.35_f32;
            let n = 26;
            let mut pts: Vec<egui::Pos2> = Vec::with_capacity(n + 1);
            for i in 0..=n {
                let t = a0 + (a1 - a0) * i as f32 / n as f32;
                pts.push(c + egui::vec2(t.cos(), t.sin()) * r);
            }
            let stroke = Stroke::new(1.7_f32, color);
            p.add(egui::Shape::line(pts, stroke));
            // 箭头：在末端沿切线方向画两条短线
            let tip = c + egui::vec2(a1.cos(), a1.sin()) * r;
            let tv = egui::vec2(-a1.sin(), a1.cos());
            let nv = egui::vec2(-tv.y, tv.x);
            let b1 = tip - tv * 4.2 + nv * 2.6;
            let b2 = tip - tv * 4.2 - nv * 2.6;
            p.line_segment([tip, b1], stroke);
            p.line_segment([tip, b2], stroke);
            let _ = TAU;
        }

        fn paint_monitor_icon(p: &egui::Painter, c: egui::Pos2, color: Color32) {
            let stroke = Stroke::new(1.6_f32, color);
            let scr = Rect::from_center_size(c + egui::vec2(0.0, -2.0), egui::vec2(18.0, 12.0));
            p.rect_stroke(scr, CornerRadius::same(2), stroke, StrokeKind::Inside);
            p.line_segment([egui::pos2(c.x, scr.bottom()), egui::pos2(c.x, scr.bottom() + 4.0)], stroke);
            p.line_segment([egui::pos2(c.x - 5.0, scr.bottom() + 4.0), egui::pos2(c.x + 5.0, scr.bottom() + 4.0)], stroke);
        }

        let mode_title = if self.mode_desktop { "切换大屏模式" } else { "切换桌面模式" };
        let mode_desc = if self.mode_desktop { "全屏手柄界面，手柄按 A 即可启动游戏" } else { "回到键鼠操作的窗口界面" };
        let options: [(&str, &str, &str, &str, bool); 4] = [
            ("mode", mode_title, mode_desc, "", false),
            ("restart", "重启", "重新启动 PC Game Master，配置与记录都保留", "↻", false),
            ("quit", "关闭", "退出 PC Game Master，正在运行的游戏不受影响", "✕", false),
            ("shutdown", "关机", "延迟 10 秒执行，期间可取消", "⏻", true),
        ];
        let mut oy = inner.top() + 44.0;
        let row_h = 66.0;
        for (i, (key, title, desc, ico, danger)) in options.iter().enumerate() {
            let r = Rect::from_min_size(egui::pos2(inner.left(), oy), egui::vec2(inner.width(), row_h));
            oy += row_h + 6.0;
            let resp = ui.interact(r, ui.id().with(("power_opt", i)), Sense::click());
            if resp.hovered() {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            }
            let focused = self.power_focus == i && ui.ctx().memory(|m| m.focused().is_some() || true);
            let hover_like = resp.hovered() || focused;
            let base = if *danger { rgba(Color32::from_rgb(255, 91, 110), 10) } else { rgba(Color32::WHITE, 9) };
            let fill = if hover_like {
                if *danger { rgba(DANGER, 40) } else { rgba(ACCENT, 40) }
            } else {
                base
            };
            let stroke = if hover_like {
                Stroke::new(1.0_f32, if *danger { DANGER } else { ACCENT })
            } else {
                Stroke::new(1.0_f32, rgba(Color32::WHITE, 10))
            };
            p.rect(r, CornerRadius::same(12), fill, stroke, StrokeKind::Inside);
            if resp.hovered() {
                // 悬停同步高亮到该项，方便手感一致
                // （不改 self.power_focus 以免和键盘焦点打架）
            }
            let ico_rect = Rect::from_min_size(egui::pos2(r.left() + 14.0, r.center().y - 18.0), egui::vec2(36.0, 36.0));
            let ico_bg = if hover_like {
                if *danger { DANGER } else { rgba(ACCENT, 100) }
            } else if *danger {
                rgba(DANGER, 40)
            } else {
                rgba(ACCENT, 38)
            };
            p.rect_filled(ico_rect, CornerRadius::same(11), ico_bg);
            let ico_col = if *danger { Color32::from_rgb(0xff, 0xbc, 0xc4) } else { Color32::from_rgb(0xa7, 0xca, 0xff) };
            if *key == "mode" {
                paint_monitor_icon(&p, ico_rect.center(), ico_col);
            } else if *key == "restart" {
                paint_restart_icon(&p, ico_rect.center(), 6.5, ico_col);
            } else {
                p.text(ico_rect.center(), Align2::CENTER_CENTER, *ico, normal_font(14.0), ico_col);
            }
            p.text(egui::pos2(ico_rect.right() + 12.0, r.top() + 22.0), Align2::LEFT_CENTER, *title, bold_font(13.5), if *danger { Color32::from_rgb(0xff, 0xbc, 0xc4) } else { TEXT });
            p.text(egui::pos2(ico_rect.right() + 12.0, r.top() + 42.0), Align2::LEFT_CENTER, *desc, normal_font(11.0), MUTED);
            if resp.clicked() {
                self.ask_power(key);
                return;
            }
        }
        p.line_segment([egui::pos2(inner.left(), inner.bottom() - 30.0), egui::pos2(inner.right(), inner.bottom() - 30.0)], Stroke::new(1.0_f32, rgba(Color32::WHITE, 18)));
        p.text(
            egui::pos2(inner.left() + 4.0, inner.bottom() - 12.0),
            Align2::LEFT_CENTER,
            "↑↓←→ 选择   Enter / A 确定   Esc / B 返回",
            normal_font(11.0),
            MUTED,
        );
    }

    /* ----------------------------- 关机倒计时 / 状态提示 ----------------------------- */

    pub fn paint_shutdown_bar(&mut self, ui: &mut Ui) {
        if self.shutdown_deadline.is_none() {
            return;
        }
        let screen = ui.max_rect();
        let text = format!("系统将在 {} 秒后关机", self.shutdown_left.max(0));
        let f = normal_font(14.0);
        let tw = text_size(ui, &text, &f).x;
        let bw = tw + 16.0 + 100.0 + 16.0 + 32.0;
        let rect = Rect::from_min_size(egui::pos2(screen.center().x - bw / 2.0, screen.bottom() - 26.0 - 48.0), egui::vec2(bw, 48.0));
        let p = ui.painter();
        p.rect(rect, CornerRadius::same(12), rgba(Color32::from_rgb(38, 12, 18), 245), Stroke::new(1.0_f32, DANGER), StrokeKind::Inside);
        p.text(egui::pos2(rect.left() + 18.0, rect.center().y), Align2::LEFT_CENTER, &text, f, Color32::from_rgb(0xff, 0xe3, 0xe7));
        let br = Rect::from_min_size(egui::pos2(rect.right() - 18.0 - 96.0, rect.center().y - 16.0), egui::vec2(96.0, 32.0));
        let resp = ui.interact(br, ui.id().with("cancel_shutdown"), Sense::click());
        if resp.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        p.rect(br, CornerRadius::same(9), if resp.hovered() { Color32::from_rgb(0xff, 0x74, 0x84) } else { DANGER }, Stroke::new(1.0_f32, DANGER), StrokeKind::Inside);
        p.text(br.center(), Align2::CENTER_CENTER, "取消关机", bold_font(13.0), Color32::WHITE);
        if resp.clicked() {
            self.cancel_shutdown();
        }
    }

    pub fn paint_status(&mut self, ui: &Ui) {
        let Some((msg, t)) = self.status.clone() else { return };
        let elapsed = t.elapsed();
        let alpha = if elapsed > Duration::from_millis(2200) {
            let remain = 2600u64.saturating_sub(elapsed.as_millis() as u64);
            ((remain as f32 / 400.0).clamp(0.0, 1.0) * 255.0) as u8
        } else {
            255
        };
        let screen = ui.max_rect();
        let f = normal_font(13.0);
        let max_w = screen.width() * 0.8 - 36.0;
        let gal = wrap_galley(ui, &msg, &f, TEXT, max_w.max(120.0));
        let bw = gal.size().x + 36.0;
        let bh = gal.size().y + 20.0;
        let y = if self.mode_desktop && self.detail_id.is_none() {
            screen.bottom() - 16.0 - bh
        } else {
            78.0
        };
        let rect = Rect::from_min_size(egui::pos2(screen.center().x - bw / 2.0, y), egui::vec2(bw, bh));
        let p = ui.painter();
        p.rect(rect, CornerRadius::same(10), rgba(Color32::from_rgb(8, 11, 17), alpha), Stroke::new(1.0_f32, rgba(BORDER, alpha)), StrokeKind::Inside);
        let gal = wrap_galley(ui, &msg, &f, rgba(TEXT, alpha), max_w.max(120.0));
        p.galley(egui::pos2(rect.left() + 18.0, rect.top() + 10.0), gal, rgba(TEXT, alpha));
    }
}

pub fn dlc_age_text(ts: i64) -> String {
    if ts <= 0 {
        return String::new();
    }
    let now = chrono::Local::now().timestamp_millis();
    let min = ((now - ts) / 60000).max(0);
    if min < 1 {
        "刚刚更新".into()
    } else if min < 60 {
        format!("{} 分钟前更新", min)
    } else {
        let h = min / 60;
        if h < 24 {
            format!("{} 小时前更新", h)
        } else {
            format!("{} 天前更新", h / 24)
        }
    }
}
