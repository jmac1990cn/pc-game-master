//! 主题：颜色常量、内嵌字体子集（寒蝉圆黑体 Regular 正文 + Light 标题 / Symbols 2，全界面圆体无粗体）、egui 样式与常用绘制辅助。

use eframe::egui::{self, Color32, CornerRadius, FontFamily, FontId, Stroke, TextStyle};

pub const BG: Color32 = Color32::from_rgb(0x0b, 0x0e, 0x14);
pub const PANEL: Color32 = Color32::from_rgb(0x14, 0x19, 0x25);
pub const PANEL2: Color32 = Color32::from_rgb(0x1c, 0x24, 0x33);
pub const TEXT: Color32 = Color32::from_rgb(0xe8, 0xed, 0xf5);
pub const MUTED: Color32 = Color32::from_rgb(0x93, 0xa0, 0xb5);
pub const ACCENT: Color32 = Color32::from_rgb(0x4f, 0x9d, 0xff);
pub const ACCENT2: Color32 = Color32::from_rgb(0x1b, 0x6f, 0xff);
pub const DANGER: Color32 = Color32::from_rgb(0xff, 0x5b, 0x6e);
pub const BORDER: Color32 = Color32::from_rgb(0x28, 0x31, 0x45);

pub fn rgba(c: Color32, a: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), a)
}

pub fn bold_font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("bold".into()))
}

pub fn normal_font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Proportional)
}

/// 内嵌字体子集（由 `native/tools/gen_fonts.py` 生成，来源为 OFL 授权的寒蝉圆黑体 / Noto Sans Symbols 2）：
/// - 正文：寒蝉圆黑体 Regular（wght 400，幼圆风格），GB2312 全集 + 源码用到的全部字符 + 可打印 ASCII + Latin-1，约 3.0MB；
/// - 标题 / 按钮：寒蝉圆黑体 Light（wght 300，更细），同样字符集，约 3.0MB。
///   `bold_font()` 保留函数名以兼容既有调用，实际指向 **Light** 字重：全界面不使用加粗，标题比正文更细。
/// - 符号：▾ ▴ ✕ ⏻ 等圆体缺失的少量符号，约 3KB
///
/// 全部 `include_bytes!` 静态内嵌 + `FontData::from_static`（零拷贝、不占堆内存、按需分页）。
const FONT_REGULAR: &[u8] = include_bytes!("../assets/fonts/ChillRoundGothic-Regular.subset.ttf");
const FONT_LIGHT: &[u8] = include_bytes!("../assets/fonts/ChillRoundGothic-Light.subset.ttf");
const FONT_SYMBOLS: &[u8] = include_bytes!("../assets/fonts/NotoSansSymbols2.subset.ttf");

pub fn setup(ctx: &egui::Context) {
    // ---- 字体：全部使用内嵌子集，不再读取系统字体 ----
    let mut fonts = egui::FontDefinitions::default();
    fonts
        .font_data
        .insert("cjk".to_owned(), std::sync::Arc::new(egui::FontData::from_static(FONT_REGULAR)));
    fonts
        .font_data
        .insert("cjk_light".to_owned(), std::sync::Arc::new(egui::FontData::from_static(FONT_LIGHT)));
    fonts
        .font_data
        .insert("sym".to_owned(), std::sync::Arc::new(egui::FontData::from_static(FONT_SYMBOLS)));
    fonts.families.insert(FontFamily::Proportional, vec!["cjk".to_owned(), "sym".to_owned()]);
    fonts.families.insert(FontFamily::Monospace, vec!["cjk".to_owned(), "sym".to_owned()]);
    // 标题 / 按钮（原「bold」family）改用 Light 字重：比正文更细，全界面不加粗
    fonts.families.insert(
        FontFamily::Name("bold".into()),
        vec!["cjk_light".to_owned(), "sym".to_owned(), "cjk".to_owned()],
    );
    ctx.set_fonts(fonts);

    // 强制深色主题：eframe 默认跟随系统（浅色时会把我们的深色样式覆盖回默认浅色控件）
    ctx.set_theme(egui::ThemePreference::Dark);
    let mut style = (*ctx.style()).clone();
    style.text_styles = [
        (TextStyle::Small, normal_font(11.0)),
        (TextStyle::Body, normal_font(14.0)),
        (TextStyle::Button, normal_font(13.5)),
        (TextStyle::Heading, bold_font(22.0)),
        (TextStyle::Monospace, FontId::new(12.5, FontFamily::Monospace)),
    ]
    .into();
    style.spacing.item_spacing = egui::vec2(8.0, 8.0);
    style.spacing.button_padding = egui::vec2(12.0, 7.0);
    style.spacing.window_margin = egui::Margin::same(0);

    let mut v = egui::Visuals::dark();
    v.override_text_color = Some(TEXT);
    v.panel_fill = BG;
    v.window_fill = PANEL;
    v.window_stroke = Stroke::new(1.0_f32, BORDER);
    v.window_corner_radius = CornerRadius::same(16);
    v.extreme_bg_color = PANEL2;
    v.faint_bg_color = Color32::from_rgb(0x17, 0x1e, 0x2c);
    v.selection.bg_fill = ACCENT2;
    v.selection.stroke = Stroke::new(1.0_f32, Color32::WHITE);
    v.hyperlink_color = ACCENT;
    v.widgets.noninteractive.bg_fill = PANEL;
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, TEXT);
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, BORDER);
    v.widgets.noninteractive.corner_radius = CornerRadius::same(10);
    v.widgets.inactive.bg_fill = PANEL2;
    v.widgets.inactive.weak_bg_fill = PANEL2;
    v.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, BORDER);
    v.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, TEXT);
    v.widgets.inactive.corner_radius = CornerRadius::same(9);
    v.widgets.hovered.bg_fill = Color32::from_rgb(0x23, 0x2e, 0x42);
    v.widgets.hovered.weak_bg_fill = Color32::from_rgb(0x23, 0x2e, 0x42);
    v.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, ACCENT);
    v.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, Color32::WHITE);
    v.widgets.hovered.corner_radius = CornerRadius::same(9);
    v.widgets.active.bg_fill = ACCENT2;
    v.widgets.active.weak_bg_fill = ACCENT2;
    v.widgets.active.bg_stroke = Stroke::new(1.0_f32, ACCENT2);
    v.widgets.active.fg_stroke = Stroke::new(1.0_f32, Color32::WHITE);
    v.widgets.active.corner_radius = CornerRadius::same(9);
    v.widgets.open.bg_fill = PANEL2;
    v.widgets.open.weak_bg_fill = PANEL2;
    v.widgets.open.bg_stroke = Stroke::new(1.0_f32, ACCENT);
    v.widgets.open.fg_stroke = Stroke::new(1.0_f32, TEXT);
    style.visuals = v;
    ctx.set_style_of(egui::Theme::Dark, style.clone());
    ctx.set_style_of(egui::Theme::Light, style);
}

/* ----------------------------- 绘制小工具 ----------------------------- */

/// 按「cover」方式（等比缩放裁切，铺满目标矩形）计算纹理 UV
pub fn cover_uv(rect_w: f32, rect_h: f32, tex_w: f32, tex_h: f32) -> egui::Rect {
    if rect_w <= 0.0 || rect_h <= 0.0 || tex_w <= 0.0 || tex_h <= 0.0 {
        return egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
    }
    let win_aspect = rect_w / rect_h;
    let img_aspect = tex_w / tex_h;
    if img_aspect > win_aspect {
        // 图更宽：裁左右
        let keep = win_aspect / img_aspect;
        let dx = (1.0 - keep) / 2.0;
        egui::Rect::from_min_max(egui::pos2(dx, 0.0), egui::pos2(1.0 - dx, 1.0))
    } else {
        // 图更高：裁上下
        let keep = img_aspect / win_aspect;
        let dy = (1.0 - keep) / 2.0;
        egui::Rect::from_min_max(egui::pos2(0.0, dy), egui::pos2(1.0, 1.0 - dy))
    }
}

/// 在矩形内画一张铺满的图片（cover 裁切）。
/// `radius` 为圆角半径：图片按圆角裁剪（带抗锯齿），避免直角图片盖到卡片圆角外。
pub fn paint_cover_round(
    painter: &egui::Painter,
    rect: egui::Rect,
    tex: egui::TextureId,
    tex_size: [u32; 2],
    tint: Color32,
    radius: u8,
) {
    if rect.width() <= 1.0 || rect.height() <= 1.0 {
        return;
    }
    let uv = cover_uv(rect.width(), rect.height(), tex_size[0] as f32, tex_size[1] as f32);
    if radius == 0 {
        painter.image(tex, rect, uv, tint);
    } else {
        painter.add(
            egui::epaint::RectShape::filled(rect, egui::CornerRadius::same(radius), tint)
                .with_texture(tex, uv),
        );
    }
}

/// 在矩形内画一张铺满的图片（cover 裁切，直角）
pub fn paint_cover(
    painter: &egui::Painter,
    rect: egui::Rect,
    tex: egui::TextureId,
    tex_size: [u32; 2],
    tint: Color32,
) {
    paint_cover_round(painter, rect, tex, tex_size, tint, 0);
}

/// 横向线性渐变（左到右），用于嵌入式详情页左侧信息区压暗，保证文字可读
pub fn paint_hgradient(painter: &egui::Painter, rect: egui::Rect, left: Color32, right: Color32) {
    if rect.width() <= 0.0 || rect.height() <= 0.0 || left == right {
        return;
    }
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(egui::pos2(rect.left(), rect.top()), left);
    mesh.colored_vertex(egui::pos2(rect.right(), rect.top()), right);
    mesh.colored_vertex(egui::pos2(rect.right(), rect.bottom()), right);
    mesh.colored_vertex(egui::pos2(rect.left(), rect.bottom()), left);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    painter.add(egui::Shape::mesh(mesh));
}

/// 竖向线性渐变（用于背景上下压暗保证文字可读）。
/// 用单个 quad + 顶点色插值绘制：一次 draw call，且不会有多条半透明横条互相重叠产生的接缝暗线。
pub fn paint_vgradient(painter: &egui::Painter, rect: egui::Rect, top: Color32, bottom: Color32, _steps: usize) {
    if rect.width() <= 0.0 || rect.height() <= 0.0 || top == bottom {
        return;
    }
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(egui::pos2(rect.left(), rect.top()), top);
    mesh.colored_vertex(egui::pos2(rect.right(), rect.top()), top);
    mesh.colored_vertex(egui::pos2(rect.right(), rect.bottom()), bottom);
    mesh.colored_vertex(egui::pos2(rect.left(), rect.bottom()), bottom);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    painter.add(egui::Shape::mesh(mesh));
}


