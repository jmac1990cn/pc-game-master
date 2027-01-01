//! 成就弹窗（Windows 原生实现）。
//!
//! - 渲染：纯软件光栅（自研合成器 + `ab_glyph` 按需字形光栅），不依赖 WebView2 / GPU 上下文；
//! - 窗口：独立 Win32 分层窗口（`WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW |
//!   WS_EX_NOACTIVATE | WS_EX_TRANSPARENT`），用 `UpdateLayeredWindow` 提交预乘 RGBA 位图。
//!   它与主窗口最小化 / 内存回收完全无关，游戏运行时主窗口收起也照样弹；
//! - 样式：
//!   - `Wow`：《魔兽世界》正式服成就提示条 1:1 复刻（310×101 卡面 + 74×74 图标框 +
//!     62×55 金翼盾牌 + 400×171 发光 + 67×85 扫光），盾牌数字 = 全球解锁百分比；
//!   - `Xbox` / `PlayStation` / `Steam` / `Nintendo`：移植自 Decky 插件
//!     Achievement Customizer 的对应主题（配色、圆角、图标形状/描边、入场动画：
//!     Xbox 展开、PlayStation 下落、Steam 滑入、Nintendo 淡入）；
//! - 时序：0.2s 淡入 → 4.05s 停留 → 1.5s 淡出；魔兽样式发光 0.76s（峰值 0.6）、
//!   扫光 0.85s 右移 240px；
//! - 自动截图：弹窗出现瞬间抓取所在显示器画面，等发光与扫光都结束（约 1.1s）后把弹窗画布叠加进截图并存为 PNG。

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::mpsc::{self, Sender};
use std::sync::OnceLock;

/// 弹窗视觉样式
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Style {
    /// 魔兽世界（正式服 1:1 复刻）
    Wow,
    Xbox,
    PlayStation,
    Steam,
    Nintendo,
}

impl Style {
    /// 把设置项 / 接口字段解析为样式；未知值退回魔兽样式
    pub fn parse(s: &str) -> Style {
        match s.trim().to_ascii_lowercase().as_str() {
            "xbox" => Style::Xbox,
            "playstation" | "ps" | "ps4" | "ps5" => Style::PlayStation,
            "steam" => Style::Steam,
            "nintendo" | "switch" | "ns" => Style::Nintendo,
            _ => Style::Wow,
        }
    }

    /// 解析设置项：`auto` 时按游戏平台自动选择
    pub fn parse_setting(s: &str, platform: &str) -> Style {
        if s.trim().eq_ignore_ascii_case("auto") {
            return Style::for_platform(platform);
        }
        Style::parse(s)
    }

    /// 平台自动样式：Steam→Steam、Xbox→Xbox、PlayStation→PlayStation、
    /// Nintendo/Switch→Nintendo；其余平台（Epic / 育碧 / 战网 / GOG / EA 等）用 Xbox 风格
    /// （即 Achievement Customizer 的默认主题）
    pub fn for_platform(platform: &str) -> Style {
        match platform.trim().to_ascii_lowercase().as_str() {
            "steam" => Style::Steam,
            "playstation" | "ps" | "ps4" | "ps5" => Style::PlayStation,
            "nintendo" | "switch" | "ns" => Style::Nintendo,
            _ => Style::Xbox,
        }
    }

    pub fn key(&self) -> &'static str {
        match self {
            Style::Wow => "wow",
            Style::Xbox => "xbox",
            Style::PlayStation => "playstation",
            Style::Steam => "steam",
            Style::Nintendo => "nintendo",
        }
    }
}

/// 一条待展示的成就弹窗
#[derive(Debug, Clone)]
pub struct ToastRequest {
    pub title: String,
    /// 成就描述（非魔兽样式显示；魔兽样式忽略）
    pub desc: String,
    pub label: String,
    pub percent: Option<f32>,
    pub icon: Option<Vec<u8>>,
    pub position: String,
    pub scale: f32,
    pub style: Style,
    /// 背景不透明度（0.0–1.0）：只作用于卡片 / 底框与相关光效，图标、文字、盾牌不受影响
    pub bg_opacity: f32,
    /// 非空时：弹窗出现时自动截图并保存到该目录
    pub shot_dir: Option<PathBuf>,
}


static TX: OnceLock<Sender<ToastRequest>> = OnceLock::new();

fn sender() -> &'static Sender<ToastRequest> {
    TX.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<ToastRequest>();
        let _ = std::thread::Builder::new()
            .name("ach-toast".into())
            .spawn(move || {
                #[cfg(windows)]
                imp::run(rx);
                #[cfg(not(windows))]
                {
                    let _ = rx.recv();
                }
            });
        tx
    })
}

/// 弹出成就弹窗（入队，由弹窗线程依次展示）
pub fn show(req: ToastRequest) {
    let _ = sender().send(req);
}

/// 设置页「预览弹窗」：用内置示例图标展示完整动画（默认「声名远扬 / 10%」）
pub fn preview(
    position: &str,
    scale: f32,
    style: Style,
    shot_dir: Option<PathBuf>,
    bg_opacity: f32,
) {
    show(ToastRequest {
        title: "声名远扬".to_string(),
        desc: "完成一次看似不可能的挑战".to_string(),
        label: "获得成就".to_string(),
        percent: Some(10.0),
        icon: Some(include_bytes!("../assets/wow/sample-icon.png").to_vec()),
        position: position.to_string(),
        scale,
        style,
        bg_opacity: bg_opacity.clamp(0.0, 1.0),
        shot_dir,
    });
}

/// 预热：提前启动弹窗线程并加载贴图 / 字体（在主程序启动时调用，避免首次成就弹窗等待资源加载）
pub fn warm_up() {
    let _ = sender();
}

/* ============================================================================
 *  以下为平台无关的排版与软件渲染（单元测试会直接调用并导出 PNG 校验）
 * ========================================================================== */

const CARD_W: f32 = 310.0;
const CARD_H: f32 = 101.0;
const WIN_W: f32 = 400.0;
const WIN_H: f32 = 171.0;
const CARD_X: f32 = 45.0;
const CARD_Y: f32 = 35.0;

const FADE_IN: f32 = 0.20;
const HOLD: f32 = 4.05;
const FADE_OUT: f32 = 1.50;
const TOTAL: f32 = FADE_IN + HOLD + FADE_OUT;
const GLOW_START: f32 = 0.15;
const GLOW_DUR: f32 = 0.76;
const GLOW_PEAK: f32 = 0.60;
const SHINE_START: f32 = 0.20;
const SHINE_DUR: f32 = 0.85;
const SHINE_TRAVEL: f32 = 240.0;

/// 自动截图时机：等扫光完全扫出卡面（SHINE_START + SHINE_DUR）后再留 50ms 余量，
/// 避免高亮扫过标题 / 描述时挡住文字；此时发光已结束、入场动画与淡入均已完成，
/// 仍处于 HOLD 停留段（4.25s 后才开始淡出）。
const CAPTURE_AT: f32 = SHINE_START + SHINE_DUR + 0.05;

/// 其它平台风格（Xbox / PlayStation / Steam / Nintendo）的卡片布局（逻辑像素）
const CARD2_X: f32 = 40.0;
const CARD2_Y: f32 = 40.5;
const CARD2_W: f32 = 320.0;
const CARD2_H: f32 = 90.0;

/// 预乘 RGBA 图像
struct Img {
    w: usize,
    h: usize,
    data: Vec<u8>,
}

struct Canvas {
    w: usize,
    h: usize,
    data: Vec<u8>, // 预乘 RGBA
}

impl Canvas {
    fn new(w: usize, h: usize) -> Self {
        Canvas {
            w,
            h,
            data: vec![0u8; w * h * 4],
        }
    }
}

/// 把预乘 RGBA 的弹窗画布叠加到不透明背景（RGBA8）上，用于成就截图合成
fn composite_capture(
    mut bg: Vec<u8>,
    w: usize,
    h: usize,
    canvas: &Canvas,
    ox: i32,
    oy: i32,
) -> Vec<u8> {
    if bg.len() < w * h * 4 {
        return bg;
    }
    for cy in 0..canvas.h {
        let dy = oy + cy as i32;
        if dy < 0 || dy >= h as i32 {
            continue;
        }
        for cx in 0..canvas.w {
            let dx = ox + cx as i32;
            if dx < 0 || dx >= w as i32 {
                continue;
            }
            let si = (cy * canvas.w + cx) * 4;
            let a = canvas.data[si + 3] as f32 / 255.0;
            if a <= 0.0 {
                continue;
            }
            let di = ((dy as usize) * w + dx as usize) * 4;
            let inv = 1.0 - a;
            bg[di] = (canvas.data[si] as f32 + bg[di] as f32 * inv).clamp(0.0, 255.0) as u8;
            bg[di + 1] =
                (canvas.data[si + 1] as f32 + bg[di + 1] as f32 * inv).clamp(0.0, 255.0) as u8;
            bg[di + 2] =
                (canvas.data[si + 2] as f32 + bg[di + 2] as f32 * inv).clamp(0.0, 255.0) as u8;
            bg[di + 3] = 255;
        }
    }
    bg
}

fn decode_image(bytes: &[u8]) -> Option<Img> {
    let img = image::load_from_memory(bytes).ok()?.to_rgba8();
    let (w, h) = img.dimensions();
    let mut data = Vec::with_capacity((w as usize) * (h as usize) * 4);
    for px in img.pixels() {
        let [r, g, b, a] = px.0;
        let af = a as u32;
        data.push(((r as u32 * af + 127) / 255) as u8);
        data.push(((g as u32 * af + 127) / 255) as u8);
        data.push(((b as u32 * af + 127) / 255) as u8);
        data.push(a);
    }
    Some(Img {
        w: w as usize,
        h: h as usize,
        data,
    })
}

#[inline]
fn blend_over_px(dst: &mut [u8], sr: f32, sg: f32, sb: f32, sa: f32) {
    let inv = 1.0 - sa;
    dst[0] = (sr + dst[0] as f32 * inv).clamp(0.0, 255.0) as u8;
    dst[1] = (sg + dst[1] as f32 * inv).clamp(0.0, 255.0) as u8;
    dst[2] = (sb + dst[2] as f32 * inv).clamp(0.0, 255.0) as u8;
    dst[3] = (sa * 255.0 + dst[3] as f32 * inv).clamp(0.0, 255.0) as u8;
}

#[inline]
fn blend_add_px(dst: &mut [u8], sr: f32, sg: f32, sb: f32, sa: f32) {
    dst[0] = (dst[0] as f32 + sr).clamp(0.0, 255.0) as u8;
    dst[1] = (dst[1] as f32 + sg).clamp(0.0, 255.0) as u8;
    dst[2] = (dst[2] as f32 + sb).clamp(0.0, 255.0) as u8;
    dst[3] = (dst[3] as f32 + sa).clamp(0.0, 255.0) as u8;
}

#[inline]
fn sample_bilinear(img: &Img, x: f32, y: f32) -> [f32; 4] {
    if img.w == 0 || img.h == 0 {
        return [0.0; 4];
    }
    let x = x.clamp(0.0, (img.w - 1) as f32);
    let y = y.clamp(0.0, (img.h - 1) as f32);
    let x0 = x.floor() as usize;
    let y0 = y.floor() as usize;
    let x1 = (x0 + 1).min(img.w - 1);
    let y1 = (y0 + 1).min(img.h - 1);
    let fx = x - x0 as f32;
    let fy = y - y0 as f32;
    let p = |ix: usize, iy: usize, c: usize| img.data[(iy * img.w + ix) * 4 + c] as f32;
    let mut out = [0.0f32; 4];
    for c in 0..4 {
        let top = p(x0, y0, c) * (1.0 - fx) + p(x1, y0, c) * fx;
        let bot = p(x0, y1, c) * (1.0 - fx) + p(x1, y1, c) * fx;
        out[c] = top * (1.0 - fy) + bot * fy;
    }
    out
}

/// 把图像绘制到画布矩形 (dx, dy, dw, dh)，alpha 为整体透明度；additive=true 时使用加色混合（发光 / 扫光）
fn draw_img(
    cv: &mut Canvas,
    img: &Img,
    dx: f32,
    dy: f32,
    dw: f32,
    dh: f32,
    alpha: f32,
    additive: bool,
) {
    draw_img_inner(cv, img, dx, dy, dw, dh, alpha, additive, None);
}

/// 带圆角遮罩的图像绘制：mask = (x, y, w, h, radius)，遮罩外的像素丢弃
#[allow(clippy::too_many_arguments)]
fn draw_img_masked(
    cv: &mut Canvas,
    img: &Img,
    dx: f32,
    dy: f32,
    dw: f32,
    dh: f32,
    alpha: f32,
    additive: bool,
    mask: (f32, f32, f32, f32, f32),
) {
    draw_img_inner(cv, img, dx, dy, dw, dh, alpha, additive, Some(mask));
}

#[allow(clippy::too_many_arguments)]
fn draw_img_inner(
    cv: &mut Canvas,
    img: &Img,
    dx: f32,
    dy: f32,
    dw: f32,
    dh: f32,
    alpha: f32,
    additive: bool,
    mask: Option<(f32, f32, f32, f32, f32)>,
) {
    if dw <= 0.0 || dh <= 0.0 || alpha <= 0.0 || img.w == 0 || img.h == 0 {
        return;
    }
    let x0 = dx.floor().max(0.0) as i32;
    let y0 = dy.floor().max(0.0) as i32;
    let x1 = (dx + dw).ceil().min(cv.w as f32) as i32;
    let y1 = (dy + dh).ceil().min(cv.h as f32) as i32;
    let exact = mask.is_none()
        && (dw - img.w as f32).abs() < 0.001
        && (dh - img.h as f32).abs() < 0.001
        && (dx - dx.round()).abs() < 0.001
        && (dy - dy.round()).abs() < 0.001;
    let ox = dx.round() as i32;
    let oy = dy.round() as i32;
    for py in y0..y1 {
        for px in x0..x1 {
            let mut m = 1.0f32;
            if let Some((mx, my, mw, mh, mr)) = mask {
                let sd = sd_round_rect(px as f32 + 0.5, py as f32 + 0.5, mx, my, mw, mh, mr);
                m = (0.5 - sd).clamp(0.0, 1.0);
                if m <= 0.0 {
                    continue;
                }
            }
            let a_eff = alpha * m;
            let di = ((py as usize) * cv.w + px as usize) * 4;
            if exact {
                let ix = px - ox;
                let iy = py - oy;
                if ix < 0 || iy < 0 || ix >= img.w as i32 || iy >= img.h as i32 {
                    continue;
                }
                let si = ((iy as usize) * img.w + ix as usize) * 4;
                let sr = img.data[si] as f32 * a_eff;
                let sg = img.data[si + 1] as f32 * a_eff;
                let sb = img.data[si + 2] as f32 * a_eff;
                let sa = img.data[si + 3] as f32 * a_eff;
                if sa <= 0.0 && sr <= 0.0 && sg <= 0.0 && sb <= 0.0 {
                    continue;
                }
                let dst = &mut cv.data[di..di + 4];
                if additive {
                    blend_add_px(dst, sr, sg, sb, sa);
                } else {
                    blend_over_px(dst, sr, sg, sb, sa / 255.0);
                }
            } else {
                let u = ((px as f32 + 0.5 - dx) / dw) * img.w as f32 - 0.5;
                let v = ((py as f32 + 0.5 - dy) / dh) * img.h as f32 - 0.5;
                let s = sample_bilinear(img, u, v);
                let sr = s[0] * a_eff;
                let sg = s[1] * a_eff;
                let sb = s[2] * a_eff;
                let sa = s[3] * a_eff;
                if sa <= 0.0 && sr <= 0.0 && sg <= 0.0 && sb <= 0.0 {
                    continue;
                }
                let dst = &mut cv.data[di..di + 4];
                if additive {
                    blend_add_px(dst, sr, sg, sb, sa);
                } else {
                    blend_over_px(dst, sr, sg, sb, sa / 255.0);
                }
            }
        }
    }
}

fn fill_rect(cv: &mut Canvas, x: f32, y: f32, w: f32, h: f32, col: (u8, u8, u8), alpha: f32) {
    let x0 = x.floor().max(0.0) as i32;
    let y0 = y.floor().max(0.0) as i32;
    let x1 = (x + w).ceil().min(cv.w as f32) as i32;
    let y1 = (y + h).ceil().min(cv.h as f32) as i32;
    for py in y0..y1 {
        for px in x0..x1 {
            let di = ((py as usize) * cv.w + px as usize) * 4;
            let dst = &mut cv.data[di..di + 4];
            blend_over_px(
                dst,
                col.0 as f32 * alpha,
                col.1 as f32 * alpha,
                col.2 as f32 * alpha,
                alpha,
            );
        }
    }
}

#[inline]
fn edge(a: (f32, f32), b: (f32, f32), p: (f32, f32)) -> f32 {
    (p.0 - a.0) * (b.1 - a.1) - (p.1 - a.1) * (b.0 - a.0)
}

fn fill_triangle(cv: &mut Canvas, a: (f32, f32), b: (f32, f32), c: (f32, f32), col: (u8, u8, u8), alpha: f32) {
    let minx = a.0.min(b.0).min(c.0).floor().max(0.0) as i32;
    let miny = a.1.min(b.1).min(c.1).floor().max(0.0) as i32;
    let maxx = a.0.max(b.0).max(c.0).ceil().min(cv.w as f32 - 1.0) as i32;
    let maxy = a.1.max(b.1).max(c.1).ceil().min(cv.h as f32 - 1.0) as i32;
    let area = edge(a, b, c);
    if area.abs() < 1e-5 {
        return;
    }
    for py in miny..=maxy {
        for px in minx..=maxx {
            let p = (px as f32 + 0.5, py as f32 + 0.5);
            let w0 = edge(b, c, p);
            let w1 = edge(c, a, p);
            let w2 = edge(a, b, p);
            let inside = if area > 0.0 {
                w0 >= 0.0 && w1 >= 0.0 && w2 >= 0.0
            } else {
                w0 <= 0.0 && w1 <= 0.0 && w2 <= 0.0
            };
            if inside {
                let di = ((py as usize) * cv.w + px as usize) * 4;
                let dst = &mut cv.data[di..di + 4];
                blend_over_px(
                    dst,
                    col.0 as f32 * alpha,
                    col.1 as f32 * alpha,
                    col.2 as f32 * alpha,
                    alpha,
                );
            }
        }
    }
}

/// 无图成就的兜底图标：深色底 + 金色五角星
fn draw_fallback_icon(cv: &mut Canvas, x: f32, y: f32, side: f32, s: f32) {
    fill_rect(cv, x, y, side, side, (12, 8, 5), 1.0);
    let cx = x + side / 2.0;
    let cy = y + side / 2.0;
    let outer = 16.0 * s;
    let inner = 6.8 * s;
    let mut pts = Vec::with_capacity(10);
    for i in 0..10 {
        let r = if i % 2 == 0 { outer } else { inner };
        let a = -std::f32::consts::FRAC_PI_2 + i as f32 * std::f32::consts::PI / 5.0;
        pts.push((cx + a.cos() * r, cy + a.sin() * r));
    }
    // 轻微阴影
    for i in 0..10 {
        let p0 = (pts[i].0 + 0.6 * s, pts[i].1 + 1.0 * s);
        let p1 = (pts[(i + 1) % 10].0 + 0.6 * s, pts[(i + 1) % 10].1 + 1.0 * s);
        fill_triangle(cv, (cx + 0.6 * s, cy + 1.0 * s), p0, p1, (0, 0, 0), 0.55);
    }
    for i in 0..10 {
        let p0 = pts[i];
        let p1 = pts[(i + 1) % 10];
        fill_triangle(cv, (cx, cy), p0, p1, (214, 174, 88), 1.0);
    }
    // 中心高光
    let hl = 5.2 * s;
    for i in 0..10 {
        let r = if i % 2 == 0 { hl } else { hl * 0.42 };
        let a = -std::f32::consts::FRAC_PI_2 + i as f32 * std::f32::consts::PI / 5.0;
        let p0 = (cx + a.cos() * r - 0.4 * s, cy + a.sin() * r - 0.6 * s);
        let a2 = -std::f32::consts::FRAC_PI_2 + (i + 1) as f32 * std::f32::consts::PI / 5.0;
        let r2 = if (i + 1) % 2 == 0 { hl } else { hl * 0.42 };
        let p1 = (cx + a2.cos() * r2 - 0.4 * s, cy + a2.sin() * r2 - 0.6 * s);
        fill_triangle(cv, (cx - 0.4 * s, cy - 0.6 * s), p0, p1, (255, 232, 150), 0.35);
    }
}

/* ----------------------------- 文字排版 ----------------------------- */

use ab_glyph::{Font as _, FontVec, ScaleFont as _};

/// 单个字形位图及其度量。
/// `xmin` / `ymin` 为位图左上角相对字形原点（基线左端）的像素偏移，屏幕坐标系（y 向下为正）。
struct Metrics {
    xmin: i32,
    ymin: i32,
    width: usize,
    height: usize,
    advance_width: f32,
}

struct Face {
    font: FontVec,
    cache: HashMap<(char, u32), (Metrics, Vec<u8>)>,
    /// 字形缩放换算：ab_glyph 以「ascent - descent」为 1.0 缩放，原 fontdue 以 em 为 1.0；
    /// 这里统一换算成 em 口径的像素字号，保证字号与改版前一致
    units_per_em: f32,
    height_units: f32,
}

impl Face {
    fn new(font: FontVec) -> Self {
        let units_per_em = font.units_per_em().filter(|v| *v > 0.0).unwrap_or(1000.0);
        let height_units = (font.ascent_unscaled() - font.descent_unscaled()).max(1.0);
        Face {
            font,
            cache: HashMap::new(),
            units_per_em,
            height_units,
        }
    }
    fn ab_px(&self, px: f32) -> f32 {
        px * self.height_units / self.units_per_em
    }
    fn key(ch: char, px: f32) -> (char, u32) {
        (ch, (px * 4.0).round().max(1.0) as u32)
    }
    /// 按需栅格化单个字符：只解析当前字形的轮廓，不预加载整个字库
    /// （fontdue 的 from_bytes 会把全部字形轮廓展开到 Vec，CJK 字体因此常驻数百 MB）
    fn rasterize(&self, ch: char, size: f32) -> (Metrics, Vec<u8>) {
        let font = &self.font;
        let gid = font.glyph_id(ch);
        let ab_size = self.ab_px(size);
        let advance_width = font.as_scaled(ab_size).h_advance(gid);
        let glyph = gid.with_scale_and_position(ab_size, ab_glyph::point(0.0, 0.0));
        if let Some(outlined) = font.outline_glyph(glyph) {
            let bb = outlined.px_bounds();
            let w = bb.width() as usize;
            let h = bb.height() as usize;
            if w > 0 && h > 0 {
                let mut bmp = vec![0u8; w * h];
                outlined.draw(|x, y, cov| {
                    let (x, y) = (x as usize, y as usize);
                    if x < w && y < h {
                        bmp[y * w + x] = (cov.clamp(0.0, 1.0) * 255.0).round() as u8;
                    }
                });
                return (
                    Metrics {
                        xmin: bb.min.x as i32,
                        ymin: bb.min.y as i32,
                        width: w,
                        height: h,
                        advance_width,
                    },
                    bmp,
                );
            }
        }
        (
            Metrics {
                xmin: 0,
                ymin: 0,
                width: 0,
                height: 0,
                advance_width,
            },
            Vec::new(),
        )
    }
    fn cached(&mut self, ch: char, px: f32) -> &(Metrics, Vec<u8>) {
        let key = Self::key(ch, px);
        if !self.cache.contains_key(&key) {
            let size = key.1 as f32 / 4.0;
            let raster = self.rasterize(ch, size);
            self.cache.insert(key, raster);
        }
        self.cache.get(&key).unwrap()
    }
    fn advance(&mut self, ch: char, px: f32) -> f32 {
        self.cached(ch, px).0.advance_width
    }
    fn width(&mut self, text: &str, px: f32) -> f32 {
        text.chars().map(|c| self.advance(c, px)).sum()
    }
    fn ascent_descent(&self, px: f32) -> (f32, f32) {
        let scaled = self.font.as_scaled(self.ab_px(px));
        let asc = scaled.ascent();
        let desc = scaled.descent();
        if asc.is_finite() && desc.is_finite() && asc > 0.0 {
            (asc, desc)
        } else {
            (px * 0.88, -px * 0.24)
        }
    }
}

fn load_system_font(names: &[&str], collection_index: u32) -> Option<Face> {
    for name in names {
        let path = std::path::Path::new("C://Windows//Fonts").join(name);
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        // 只保存字体原始字节并解析索引；字形轮廓在真正绘制时按需读取
        if let Ok(font) = FontVec::try_from_vec_and_index(bytes, collection_index) {
            return Some(Face::new(font));
        }
    }
    None
}

/// 绘制一行文字，返回前进宽度
#[allow(clippy::too_many_arguments)]
fn draw_text(
    cv: &mut Canvas,
    face: &mut Face,
    text: &str,
    px: f32,
    x: f32,
    baseline: f32,
    color: (u8, u8, u8),
    alpha: f32,
) -> f32 {
    if alpha <= 0.0 {
        return 0.0;
    }
    let mut pen = x;
    for ch in text.chars() {
        let (m, bmp) = face.cached(ch, px);
        let w = m.width;
        let h = m.height;
        if w > 0 && h > 0 && !bmp.is_empty() {
            let gx = (pen + m.xmin as f32).round() as i32;
            let gy = baseline.round() as i32 + m.ymin;
            for row in 0..h {
                for col in 0..w {
                    let cov = bmp[row * w + col] as f32 / 255.0;
                    if cov <= 0.0 {
                        continue;
                    }
                    let ix = gx + col as i32;
                    let iy = gy + row as i32;
                    if ix < 0 || iy < 0 || ix >= cv.w as i32 || iy >= cv.h as i32 {
                        continue;
                    }
                    let a = cov * alpha;
                    let di = ((iy as usize) * cv.w + ix as usize) * 4;
                    let dst = &mut cv.data[di..di + 4];
                    blend_over_px(
                        dst,
                        color.0 as f32 * a,
                        color.1 as f32 * a,
                        color.2 as f32 * a,
                        a,
                    );
                }
            }
        }
        pen += m.advance_width;
    }
    pen - x
}

fn tokenize(text: &str) -> Vec<String> {
    let mut tokens: Vec<String> = Vec::new();
    let mut word = String::new();
    for ch in text.chars() {
        if !ch.is_ascii() || ch.is_whitespace() {
            if !word.is_empty() {
                tokens.push(std::mem::take(&mut word));
            }
            if ch.is_whitespace() {
                if tokens.last().map(|t| t != " ").unwrap_or(false) {
                    tokens.push(" ".to_string());
                }
            } else {
                tokens.push(ch.to_string());
            }
        } else {
            word.push(ch);
        }
    }
    if !word.is_empty() {
        tokens.push(word);
    }
    tokens
}

/// 名称换行：中文按字、英文按词；最多 `max_lines` 行，放不下时末尾加省略号（对应官方 maxLines=2）
fn wrap_title(face: &mut Face, text: &str, px: f32, max_w: f32, max_lines: usize) -> Vec<String> {
    let text = text.trim();
    if text.is_empty() {
        return vec![String::new()];
    }
    let tokens = tokenize(text);
    let mut out: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut cur_w = 0.0f32;
    let mut i = 0usize;
    let mut more = false;
    let ell = "…";
    let ell_w = face.width(ell, px);

    while i < tokens.len() {
        let tok = tokens[i].clone();
        let tw = face.width(&tok, px);
        if tok == " " {
            if !cur.is_empty() {
                cur.push(' ');
                cur_w += tw;
            }
            i += 1;
            continue;
        }
        if cur_w + tw <= max_w {
            cur.push_str(&tok);
            cur_w += tw;
            i += 1;
            continue;
        }
        // 当前行放不下这个 token
        if cur.is_empty() {
            // 单个词就超过整行：按字符硬切
            let mut cut = false;
            for ch in tok.chars() {
                let cw = face.advance(ch, px);
                if cur_w + cw > max_w && !cur.is_empty() {
                    cut = true;
                    break;
                }
                cur.push(ch);
                cur_w += cw;
            }
            if cut || i + 1 < tokens.len() {
                more = true;
            }
            break;
        }
        // 还有下一行可用吗？
        if out.len() + 1 >= max_lines {
            more = true;
            break;
        }
        out.push(cur.trim_end().to_string());
        cur.clear();
        cur_w = 0.0;
        // 在本行重新处理同一个 token（不前进 i）
    }

    let mut last = cur.trim_end().to_string();
    if more && out.len() < max_lines {
        while !last.is_empty() && face.width(&last, px) + ell_w > max_w {
            last.pop();
        }
        last.push('…');
    }
    if !last.is_empty() || out.is_empty() {
        out.push(last);
    }
    out.truncate(max_lines);
    out
}

/* ============================================================================
 *  Xbox / PlayStation / Steam / Nintendo 风格（移植自 Achievement Customizer 主题）
 * ========================================================================== */

/// 圆角矩形有向距离场（像素中心坐标为 (px, py)；内部为负）
#[inline]
fn sd_round_rect(px: f32, py: f32, x: f32, y: f32, w: f32, h: f32, r: f32) -> f32 {
    let r = r.min(w * 0.5).min(h * 0.5).max(0.0);
    let cx = x + w * 0.5;
    let cy = y + h * 0.5;
    let qx = (px - cx).abs() - (w * 0.5 - r);
    let qy = (py - cy).abs() - (h * 0.5 - r);
    let ax = qx.max(0.0);
    let ay = qy.max(0.0);
    (ax * ax + ay * ay).sqrt() + qx.max(qy).min(0.0) - r
}

fn lerp_rgb(a: (u8, u8, u8), b: (u8, u8, u8), t: f32) -> (f32, f32, f32) {
    let t = t.clamp(0.0, 1.0);
    (
        a.0 as f32 + (b.0 as f32 - a.0 as f32) * t,
        a.1 as f32 + (b.1 as f32 - a.1 as f32) * t,
        a.2 as f32 + (b.2 as f32 - a.2 as f32) * t,
    )
}

struct Theme {
    primary: (u8, u8, u8),
    secondary: (u8, u8, u8),
    accent: (u8, u8, u8),
    text: (u8, u8, u8),
    desc: (u8, u8, u8),
    radius: f32,
    icon_radius: f32, // >= 999 表示圆形
    icon_border: bool,
    glow: bool,
    shine: bool,
    /// 纯色底（Steam 主题 bannerStyle=solid，不做渐变）
    solid: bool,
}

fn theme_of(style: Style) -> Option<Theme> {
    const CIRCLE: f32 = 999.0;
    Some(match style {
        Style::Wow => return None,
        Style::Xbox => Theme {
            primary: (16, 124, 16),
            secondary: (14, 107, 14),
            accent: (82, 176, 67),
            text: (255, 255, 255),
            desc: (160, 217, 160),
            radius: 12.0,
            icon_radius: CIRCLE,
            icon_border: true,
            glow: true,
            shine: true,
            solid: false,
        },
        Style::PlayStation => Theme {
            primary: (0, 48, 135),
            secondary: (0, 36, 107),
            accent: (0, 112, 209),
            text: (255, 255, 255),
            desc: (135, 206, 235),
            radius: 8.0,
            icon_radius: CIRCLE,
            icon_border: true,
            glow: true,
            shine: true,
            solid: false,
        },
        Style::Steam => Theme {
            primary: (27, 40, 56),
            secondary: (14, 22, 32),
            accent: (102, 192, 244),
            text: (199, 213, 224),
            desc: (143, 152, 160),
            radius: 4.0,
            icon_radius: 8.0,
            icon_border: false,
            glow: false,
            shine: true,
            solid: true,
        },
        Style::Nintendo => Theme {
            primary: (230, 0, 18),
            secondary: (194, 0, 16),
            accent: (255, 77, 77),
            text: (255, 255, 255),
            desc: (255, 204, 204),
            radius: 16.0,
            icon_radius: CIRCLE,
            icon_border: true,
            glow: true,
            shine: true,
            solid: false,
        },
    })
}

/// 单行文字截断（超出时末尾加省略号）
fn truncate_line(face: &mut Face, text: &str, px: f32, max_w: f32) -> String {
    let text = text.trim();
    if face.width(text, px) <= max_w {
        return text.to_string();
    }
    let ell_w = face.width("…", px);
    let mut out = String::new();
    let mut w = 0.0f32;
    for ch in text.chars() {
        let cw = face.advance(ch, px);
        if w + cw + ell_w > max_w {
            break;
        }
        out.push(ch);
        w += cw;
    }
    out.push('…');
    out
}

fn fill_round_rect(
    cv: &mut Canvas,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    radius: f32,
    col: (u8, u8, u8),
    alpha: f32,
) {
    if alpha <= 0.0 {
        return;
    }
    let x0 = (x - 1.5).floor().max(0.0) as i32;
    let y0 = (y - 1.5).floor().max(0.0) as i32;
    let x1 = (x + w + 1.5).ceil().min(cv.w as f32) as i32;
    let y1 = (y + h + 1.5).ceil().min(cv.h as f32) as i32;
    for py in y0..y1 {
        for px in x0..x1 {
            let sd = sd_round_rect(px as f32 + 0.5, py as f32 + 0.5, x, y, w, h, radius);
            let a = (0.5 - sd).clamp(0.0, 1.0) * alpha;
            if a <= 0.0 {
                continue;
            }
            let di = ((py as usize) * cv.w + px as usize) * 4;
            let dst = &mut cv.data[di..di + 4];
            blend_over_px(dst, col.0 as f32 * a, col.1 as f32 * a, col.2 as f32 * a, a);
        }
    }
}

/// 通用五角星（用作小徽记 / 兜底图标）
fn draw_star(cv: &mut Canvas, cx: f32, cy: f32, outer: f32, inner: f32, col: (u8, u8, u8), alpha: f32) {
    let mut pts = [(0.0f32, 0.0f32); 10];
    for (i, p) in pts.iter_mut().enumerate() {
        let r = if i % 2 == 0 { outer } else { inner };
        let a = -std::f32::consts::FRAC_PI_2 + i as f32 * std::f32::consts::PI / 5.0;
        *p = (cx + a.cos() * r, cy + a.sin() * r);
    }
    for i in 0..10 {
        fill_triangle(cv, (cx, cy), pts[i], pts[(i + 1) % 10], col, alpha);
    }
}

/// 卡片本体：发光 + 渐变底 + 2px 主题色描边 + 顶部高光；bg_alpha 为背景不透明度（0–1）
fn draw_theme_card(
    cv: &mut Canvas,
    th: &Theme,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    r: f32,
    s: f32,
    bg_alpha: f32,
) {
    let bg_alpha = bg_alpha.clamp(0.0, 1.0);
    if bg_alpha <= 0.0 {
        return;
    }
    // 1) 外发光（加色）
    if th.glow {
        let spread = 24.0 * s;
        let x0 = (x - spread).floor().max(0.0) as i32;
        let y0 = (y - spread - 4.0 * s).floor().max(0.0) as i32;
        let x1 = (x + w + spread).ceil().min(cv.w as f32) as i32;
        let y1 = (y + h + spread).ceil().min(cv.h as f32) as i32;
        for py in y0..y1 {
            for px in x0..x1 {
                let sd = sd_round_rect(px as f32 + 0.5, py as f32 + 0.5, x, y, w, h, r);
                let mut g = 0.0f32;
                if sd > 0.0 && sd < spread {
                    let t = 1.0 - sd / spread;
                    g = t * t * 0.50;
                } else if sd <= 0.0 {
                    // 卡片下方（被卡片覆盖）不需要发光；颜色稍后会被卡片不透明遮住
                    g = 0.0;
                }
                if g <= 0.002 {
                    continue;
                }
                let di = ((py as usize) * cv.w + px as usize) * 4;
                let dst = &mut cv.data[di..di + 4];
                blend_add_px(
                    dst,
                    th.accent.0 as f32 * g,
                    th.accent.1 as f32 * g,
                    th.accent.2 as f32 * g,
                    g * 60.0 * bg_alpha,
                );
            }
        }
    }
    // 2) 卡片：垂直渐变 + 顶部高光 + 描边
    let x0 = (x - 1.0).floor().max(0.0) as i32;
    let y0 = (y - 1.0).floor().max(0.0) as i32;
    let x1 = (x + w + 1.0).ceil().min(cv.w as f32) as i32;
    let y1 = (y + h + 1.0).ceil().min(cv.h as f32) as i32;
    let border_w = 2.0 * s;
    for py in y0..y1 {
        for px in x0..x1 {
            let pxf = px as f32 + 0.5;
            let pyf = py as f32 + 0.5;
            let sd = sd_round_rect(pxf, pyf, x, y, w, h, r);
            let a = (0.5 - sd).clamp(0.0, 1.0) * bg_alpha;
            if a <= 0.0 {
                continue;
            }
            let gy = if th.solid { 0.0 } else { ((pyf - y) / h).clamp(0.0, 1.0) };
            let (mut cr, mut cg, mut cb) = lerp_rgb(th.primary, th.secondary, gy);
            // 顶部高光
            let gloss = ((0.42 - gy) / 0.42).clamp(0.0, 1.0);
            cr += 255.0 * 0.07 * gloss;
            cg += 255.0 * 0.07 * gloss;
            cb += 255.0 * 0.07 * gloss;
            // 描边：卡内距边缘 border_w 的环带
            let bd = (sd + border_w * 0.5).abs();
            let bcov = ((border_w * 0.5 + 0.5) - bd).clamp(0.0, 1.0);
            if bcov > 0.0 {
                cr = cr + (th.accent.0 as f32 - cr) * bcov;
                cg = cg + (th.accent.1 as f32 - cg) * bcov;
                cb = cb + (th.accent.2 as f32 - cb) * bcov;
            }
            let di = ((py as usize) * cv.w + px as usize) * 4;
            let dst = &mut cv.data[di..di + 4];
            blend_over_px(dst, cr * a, cg * a, cb * a, a);
        }
    }
}

/// 圆形 / 圆角图标 + 主题描边；无图时画主题色五角星
fn draw_theme_icon(
    cv: &mut Canvas,
    img: Option<&Img>,
    th: &Theme,
    ix: f32,
    iy: f32,
    side: f32,
    s: f32,
) {
    let r = if th.icon_radius >= 900.0 {
        side * 0.5
    } else {
        th.icon_radius * s
    };
    // 描边外发光
    if th.icon_border {
        let spread = 9.0 * s;
        let x0 = (ix - spread).floor().max(0.0) as i32;
        let y0 = (iy - spread).floor().max(0.0) as i32;
        let x1 = (ix + side + spread).ceil().min(cv.w as f32) as i32;
        let y1 = (iy + side + spread).ceil().min(cv.h as f32) as i32;
        for py in y0..y1 {
            for px in x0..x1 {
                let sd = sd_round_rect(px as f32 + 0.5, py as f32 + 0.5, ix, iy, side, side, r);
                if sd <= 0.0 || sd >= spread {
                    continue;
                }
                let t = 1.0 - sd / spread;
                let g = t * t * 0.22;
                let di = ((py as usize) * cv.w + px as usize) * 4;
                let dst = &mut cv.data[di..di + 4];
                blend_add_px(
                    dst,
                    th.accent.0 as f32 * g,
                    th.accent.1 as f32 * g,
                    th.accent.2 as f32 * g,
                    g * 40.0,
                );
            }
        }
    }
    // 深色底
    fill_round_rect(cv, ix, iy, side, side, r, (0, 0, 0), 0.30);
    match img {
        Some(img) => {
            draw_img_masked(cv, img, ix, iy, side, side, 1.0, false, (ix, iy, side, side, r));
        }
        None => {
            let cx = ix + side * 0.5;
            let cy = iy + side * 0.5;
            draw_star(cv, cx + 0.6 * s, cy + 1.0 * s, 15.0 * s, 6.4 * s, (0, 0, 0), 0.45);
            draw_star(cv, cx, cy, 15.0 * s, 6.4 * s, th.accent, 1.0);
        }
    }
    // 主题色描边环
    if th.icon_border {
        let bw = 2.0 * s;
        let x0 = (ix - 1.0).floor().max(0.0) as i32;
        let y0 = (iy - 1.0).floor().max(0.0) as i32;
        let x1 = (ix + side + 1.0).ceil().min(cv.w as f32) as i32;
        let y1 = (iy + side + 1.0).ceil().min(cv.h as f32) as i32;
        for py in y0..y1 {
            for px in x0..x1 {
                let sd = sd_round_rect(px as f32 + 0.5, py as f32 + 0.5, ix, iy, side, side, r);
                let bd = (sd + bw * 0.5).abs();
                let a = ((bw * 0.5 + 0.5) - bd).clamp(0.0, 1.0);
                if a <= 0.0 {
                    continue;
                }
                let di = ((py as usize) * cv.w + px as usize) * 4;
                let dst = &mut cv.data[di..di + 4];
                blend_over_px(
                    dst,
                    th.accent.0 as f32 * a,
                    th.accent.1 as f32 * a,
                    th.accent.2 as f32 * a,
                    a,
                );
            }
        }
    }
}

fn ease_out_cubic(x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    1.0 - (1.0 - x) * (1.0 - x) * (1.0 - x)
}

fn ease_out_bounce(x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    const N1: f32 = 7.5625;
    const D1: f32 = 2.75;
    if x < 1.0 / D1 {
        N1 * x * x
    } else if x < 2.0 / D1 {
        let x = x - 1.5 / D1;
        N1 * x * x + 0.75
    } else if x < 2.5 / D1 {
        let x = x - 2.25 / D1;
        N1 * x * x + 0.9375
    } else {
        let x = x - 2.625 / D1;
        N1 * x * x + 0.984375
    }
}

/// 入场动画参数：(dx, dy, alpha, 可见行范围 [y0, y1])；y0/y1 为画布像素坐标
fn motion_state(style: Style, t: f32, s: f32) -> (f32, f32, f32, Option<(f32, f32)>) {
    match style {
        Style::Wow => (0.0, 0.0, 1.0, None),
        Style::Xbox => {
            let u = (t / 0.36).clamp(0.0, 1.0);
            let e = ease_out_cubic(u);
            let a = (t / 0.10).clamp(0.0, 1.0);
            let cy = (CARD2_Y + CARD2_H * 0.5) * s;
            let half = (CARD2_H * 0.5 * s) * e + 1.5;
            (0.0, 0.0, a, Some((cy - half, cy + half)))
        }
        Style::PlayStation => {
            let u = ((t - 0.02) / 0.46).clamp(0.0, 1.0);
            let e = ease_out_bounce(u);
            let a = (t / 0.09).clamp(0.0, 1.0);
            (0.0, -(1.0 - e) * 86.0 * s, a, None)
        }
        Style::Steam => {
            let u = ((t - 0.02) / 0.32).clamp(0.0, 1.0);
            let e = ease_out_cubic(u);
            let a = (t / 0.10).clamp(0.0, 1.0);
            ((1.0 - e) * 96.0 * s, 0.0, a, None)
        }
        Style::Nintendo => {
            let u = ((t - 0.02) / 0.34).clamp(0.0, 1.0);
            let e = ease_out_cubic(u);
            (0.0, (1.0 - e) * 12.0 * s, e, None)
        }
    }
}

/// 把入场动画（位移 / 透明度 / 展开裁剪）作用到整帧画布
fn apply_motion(src: Canvas, style: Style, t: f32, s: f32) -> Canvas {
    let (dx, dy, alpha, clip) = motion_state(style, t, s);
    let dxi = dx.round() as i32;
    let dyi = dy.round() as i32;
    let mut dst = Canvas::new(src.w, src.h);
    if alpha <= 0.0 {
        return dst;
    }
    for py in 0..src.h {
        let row_mul = match clip {
            Some((y0, y1)) => {
                let y = py as f32 + 0.5;
                ((y - y0).min(y1 - y)).clamp(0.0, 1.0)
            }
            None => 1.0,
        };
        let m = row_mul * alpha;
        if m <= 0.0 {
            continue;
        }
        let sy = py as i32 - dyi;
        if sy < 0 || sy >= src.h as i32 {
            continue;
        }
        for px in 0..src.w {
            let sx = px as i32 - dxi;
            if sx < 0 || sx >= src.w as i32 {
                continue;
            }
            let si = ((sy as usize) * src.w + sx as usize) * 4;
            let a = src.data[si + 3] as f32 * m;
            if a <= 0.0 {
                continue;
            }
            let di = ((py * src.w + px) * 4) as usize;
            dst.data[di] = (src.data[si] as f32 * m).clamp(0.0, 255.0) as u8;
            dst.data[di + 1] = (src.data[si + 1] as f32 * m).clamp(0.0, 255.0) as u8;
            dst.data[di + 2] = (src.data[si + 2] as f32 * m).clamp(0.0, 255.0) as u8;
            dst.data[di + 3] = a.clamp(0.0, 255.0) as u8;
        }
    }
    dst
}

/// 渲染一帧非魔兽风格画面（入口动画由 apply_motion 统一处理）
fn render_styled_frame(
    scene: &mut Scene,
    style: Style,
    content: &ToastContent,
    icon: Option<&Img>,
    t: f32,
    s: f32,
    bg_opacity: f32,
) -> Canvas {
    let cw = (WIN_W * s).ceil() as usize;
    let ch = (WIN_H * s).ceil() as usize;
    let mut cv = Canvas::new(cw, ch);
    let Some(th) = theme_of(style) else {
        return cv;
    };
    let card_x = CARD2_X * s;
    let card_y = CARD2_Y * s;
    let card_w = CARD2_W * s;
    let card_h = CARD2_H * s;
    let radius = th.radius * s;

    // 1) 卡片
    draw_theme_card(&mut cv, &th, card_x, card_y, card_w, card_h, radius, s, bg_opacity);

    // 2) 成就图标
    let icon_side = 48.0 * s;
    let icon_x = card_x + 14.0 * s;
    let icon_y = card_y + (CARD2_H - 48.0) * 0.5 * s;
    draw_theme_icon(&mut cv, icon, &th, icon_x, icon_y, icon_side, s);

    // 3) 扫光（裁在卡片圆角内）
    if th.shine {
        let u = (t - SHINE_START) / SHINE_DUR;
        if (0.0..=1.0001).contains(&u) {
            let u = u.clamp(0.0, 1.0);
            let a = if u < 0.15 {
                u / 0.15
            } else if u < 0.80 {
                1.0
            } else {
                (1.0 - u) / 0.20
            };
            if a > 0.0 {
                let dx = (CARD2_W - 82.0) * u * s;
                draw_img_masked(
                    &mut cv,
                    &scene.assets.shine,
                    card_x + 6.0 * s + dx,
                    card_y + (CARD2_H - 85.0) * 0.5 * s,
                    67.0 * s,
                    85.0 * s,
                    a * 0.9 * bg_opacity.clamp(0.0, 1.0),
                    true,
                    (card_x, card_y, card_w, card_h, radius),
                );
            }
        }
    }

    // 4) 文字
    let tx = card_x + 74.0 * s;
    let max_w = (CARD2_W - 74.0 - 12.0) * s;
    let has_desc = !content.desc.trim().is_empty();
    let top = if has_desc {
        card_y + 20.5 * s
    } else {
        card_y + 29.0 * s
    };
    let eyebrow_cy = top + 6.0 * s;
    let title_cy = top + 23.0 * s;
    let desc_cy = top + 42.0 * s;

    // 4.1 小标题 + 星形徽记
    if let Some(face) = scene.fonts.ui_bold.get() {
        let star_r = 4.2 * s;
        draw_star(&mut cv, tx + star_r, eyebrow_cy, star_r, star_r * 0.44, th.accent, 1.0);
        let px = 10.2 * s;
        let label = truncate_line(face, &content.label, px, max_w - 14.0 * s);
        let (asc, desc) = face.ascent_descent(px);
        let baseline = eyebrow_cy + (asc + desc) * 0.5;
        let _ = draw_text(&mut cv, face, &label, px, tx + 13.0 * s, baseline, th.accent, 1.0);

        // 4.2 百分比胶囊（右上角，仅在有数据时显示）
        if content.percent.is_some() {
            let ptext = content.percent_text();
            let ppx = 10.0 * s;
            let (pasc, pdesc) = face.ascent_descent(ppx);
            let pw = face.width(&ptext, ppx) + 12.0 * s;
            let ph = 15.0 * s;
            let pill_x = card_x + card_w - 12.0 * s - pw;
            let pill_y = eyebrow_cy - ph * 0.5;
            fill_round_rect(&mut cv, pill_x, pill_y, pw, ph, ph * 0.5, th.accent, 0.22);
            let pbase = eyebrow_cy + (pasc + pdesc) * 0.5;
            let _ = draw_text(
                &mut cv,
                face,
                &ptext,
                ppx,
                pill_x + 6.0 * s,
                pbase,
                th.desc,
                0.95,
            );
        }

        // 4.3 成就名称（单行，超长省略）
        let tpx = 14.5 * s;
        let title = truncate_line(face, &content.title, tpx, max_w);
        let (tasc, tdesc) = face.ascent_descent(tpx);
        let tbase = title_cy + (tasc + tdesc) * 0.5;
        let _ = draw_text(&mut cv, face, &title, tpx, tx, tbase, th.text, 1.0);
    }

    // 4.4 描述（单行，超长省略）
    if has_desc {
        if let Some(face) = scene.fonts.ui.get() {
            let dpx = 11.2 * s;
            let desc = truncate_line(face, &content.desc, dpx, max_w);
            let (dasc, ddesc) = face.ascent_descent(dpx);
            let dbase = desc_cy + (dasc + ddesc) * 0.5;
            let _ = draw_text(&mut cv, face, &desc, dpx, tx, dbase, th.desc, 1.0);
        }
    }

    cv
}

/* ============================================================================
 *  场景与资源
 * ========================================================================== */

struct Assets {
    frame: Img,
    iconframe: Img,
    shield: Img,
    glow: Img,
    shine: Img,
}

/// 懒加载字体：首次真正需要绘制该类文字时才从系统字体目录读取，
/// 避免启动 / 空闲时常驻几十 MB 的字体数据
struct LazyFace {
    names: &'static [&'static str],
    index: u32,
    loaded: Option<Face>,
    tried: bool,
}

impl LazyFace {
    fn new(names: &'static [&'static str], index: u32) -> Self {
        LazyFace {
            names,
            index,
            loaded: None,
            tried: false,
        }
    }
    fn get(&mut self) -> Option<&mut Face> {
        if !self.tried {
            self.tried = true;
            self.loaded = load_system_font(self.names, self.index);
        }
        self.loaded.as_mut()
    }
}

struct Fonts {
    /// 魔兽样式的标题 / 小标题字体（楷体）
    title: LazyFace,
    /// 魔兽样式的盾牌数字（衬线粗体）
    number: LazyFace,
    /// 非魔兽风格的界面字体（微软雅黑，覆盖中英文）
    ui: LazyFace,
    ui_bold: LazyFace,
}

struct Scene {
    assets: Assets,
    fonts: Fonts,
}

impl Scene {
    fn load() -> Self {
        let assets = Assets {
            frame: decode_image(include_bytes!("../assets/wow/frame.png")).expect("frame.png"),
            iconframe: decode_image(include_bytes!("../assets/wow/iconframe.png"))
                .expect("iconframe.png"),
            shield: decode_image(include_bytes!("../assets/wow/shield.png")).expect("shield.png"),
            glow: decode_image(include_bytes!("../assets/wow/glow.png")).expect("glow.png"),
            shine: decode_image(include_bytes!("../assets/wow/shine.png")).expect("shine.png"),
        };
        let fonts = Fonts {
            title: LazyFace::new(&["simkai.ttf", "msyh.ttc", "simsun.ttc"], 0),
            number: LazyFace::new(
                &["palab.ttf", "pala.ttf", "georgia.ttf", "simkai.ttf", "msyh.ttc"],
                0,
            ),
            ui: LazyFace::new(&["msyh.ttc", "segoeui.ttf", "simsun.ttc"], 0),
            ui_bold: LazyFace::new(&["msyhbd.ttc", "seguisb.ttf", "segoeuib.ttf", "msyh.ttc"], 0),
        };
        Scene { assets, fonts }
    }
}

/// 弹窗内容（一条成就）
pub struct ToastContent {
    pub label: String,
    pub title: String,
    pub desc: String,
    pub percent: Option<f32>,
}

impl ToastContent {
    fn percent_text(&self) -> String {
        match self.percent {
            Some(p) => crate::achievements::format_percent(p),
            None => "--".to_string(),
        }
    }
}

fn lifecycle_alpha(t: f32) -> f32 {
    if t <= 0.0 {
        0.0
    } else if t < FADE_IN {
        t / FADE_IN
    } else if t < FADE_IN + HOLD {
        1.0
    } else if t < TOTAL {
        (1.0 - (t - FADE_IN - HOLD) / FADE_OUT).clamp(0.0, 1.0)
    } else {
        0.0
    }
}

fn glow_alpha(t: f32) -> f32 {
    let u = (t - GLOW_START) / GLOW_DUR;
    if u < 0.0 || u > 1.0001 {
        return 0.0;
    }
    let u = u.clamp(0.0, 1.0);
    if u < 0.26 {
        GLOW_PEAK * (u / 0.26)
    } else {
        GLOW_PEAK * (1.0 - (u - 0.26) / 0.74)
    }
}

fn shine_state(t: f32) -> Option<(f32, f32)> {
    let u = (t - SHINE_START) / SHINE_DUR;
    if u < 0.0 || u > 1.0001 {
        return None;
    }
    let u = u.clamp(0.0, 1.0);
    let alpha = if u < 0.15 {
        u / 0.15
    } else if u < 0.80 {
        1.0
    } else {
        (1.0 - u) / 0.20
    };
    Some((SHINE_TRAVEL * u, alpha.clamp(0.0, 1.0)))
}

/// 渲染某一时刻的完整窗口画面（物理像素，预乘 RGBA）
fn render_scene(
    scene: &mut Scene,
    content: &ToastContent,
    icon: Option<&Img>,
    t: f32,
    scale: f32,
    style: Style,
    bg_opacity: f32,
) -> Canvas {
    let s = scale.clamp(0.5, 3.0);
    let bg_opacity = bg_opacity.clamp(0.0, 1.0);
    if style != Style::Wow {
        let life = lifecycle_alpha(t);
        if life <= 0.0 {
            return Canvas::new((WIN_W * s).ceil() as usize, (WIN_H * s).ceil() as usize);
        }
        let base = render_styled_frame(scene, style, content, icon, t, s, bg_opacity);
        let mut out = apply_motion(base, style, t, s);
        if life < 0.999 {
            for v in out.data.iter_mut() {
                *v = (*v as f32 * life).clamp(0.0, 255.0) as u8;
            }
        }
        return out;
    }
    let cw = (WIN_W * s).ceil() as usize;
    let ch = (WIN_H * s).ceil() as usize;
    let mut cv = Canvas::new(cw, ch);
    let life = lifecycle_alpha(t);
    if life <= 0.0 {
        return cv;
    }
    let card_x = CARD_X * s;
    let card_y = CARD_Y * s;
    let center_x = card_x + 162.0 * s;

    // 1) 发光（加色，位于卡面下层，向外晕开）
    let ga = glow_alpha(t) * bg_opacity;
    if ga > 0.0 {
        draw_img(&mut cv, &scene.assets.glow, 0.0, 0.0, WIN_W * s, WIN_H * s, ga, true);
    }

    // 2) 底框（310×101 整图）；背景不透明度只作用于底框与发光，图标 / 图标框 / 盾牌 / 文字保持不透明
    if bg_opacity > 0.0 {
        draw_img(
            &mut cv,
            &scene.assets.frame,
            card_x,
            card_y,
            CARD_W * s,
            CARD_H * s,
            bg_opacity,
            false,
        );
    }

    // 3) 成就图标（52×52）
    let icon_x = card_x + 14.0 * s;
    let icon_y = card_y + 26.5 * s;
    let icon_side = 52.0 * s;
    match icon {
        Some(img) => draw_img(&mut cv, img, icon_x, icon_y, icon_side, icon_side, 1.0, false),
        None => draw_fallback_icon(&mut cv, icon_x, icon_y, icon_side, s),
    }

    // 4) 图标框（74×74，压在图标上层，与原版 OVERLAY 层级一致）
    draw_img(
        &mut cv,
        &scene.assets.iconframe,
        card_x + 2.0 * s,
        card_y + 14.5 * s,
        74.0 * s,
        74.0 * s,
        1.0,
        false,
    );

    // 5) 金翼盾牌（62×55）
    draw_img(
        &mut cv,
        &scene.assets.shield,
        card_x + 236.0 * s,
        card_y + 21.0 * s,
        62.0 * s,
        55.0 * s,
        1.0,
        false,
    );

    // 6) 小标题「获得成就」（深色楷体，压在金色铭牌上）
    if let Some(face) = scene.fonts.title.get() {
        let px = 10.5 * s;
        let w = face.width(&content.label, px);
        let cy = card_y + 29.0 * s;
        let (asc, desc) = face.ascent_descent(px);
        let baseline = cy + (asc + desc) * 0.5;
        let _ = draw_text(
            &mut cv,
            face,
            &content.label,
            px,
            center_x - w / 2.0,
            baseline + 1.0 * s,
            (255, 226, 168),
            0.30,
        );
        let _ = draw_text(
            &mut cv,
            face,
            &content.label,
            px,
            center_x - w / 2.0,
            baseline,
            (29, 17, 8),
            0.95,
        );

        // 7) 成就名称（15px 楷体，155×36 居中，最多两行）
        let px_title = 15.0 * s;
        let box_w = 155.0 * s;
        let lines = wrap_title(face, &content.title, px_title, box_w, 2);
        let line_h = 17.0 * s;
        let (asc_t, desc_t) = face.ascent_descent(px_title);
        let block_h = lines.len() as f32 * line_h;
        let box_top = card_y + 35.0 * s + (36.0 * s - block_h) / 2.0;
        for (i, line) in lines.iter().enumerate() {
            if line.is_empty() {
                continue;
            }
            let lw = face.width(line, px_title);
            let lx = center_x - lw / 2.0;
            let lcy = box_top + (i as f32 + 0.5) * line_h;
            let baseline = lcy + (asc_t + desc_t) * 0.5;
            // 阴影两层：右下方深色 + 轻微扩散感
            let _ = draw_text(
                &mut cv,
                face,
                line,
                px_title,
                lx + 0.5 * s,
                baseline + 1.5 * s,
                (0, 0, 0),
                0.85,
            );
            let _ = draw_text(
                &mut cv,
                face,
                line,
                px_title,
                lx,
                baseline + 0.6 * s,
                (0, 0, 0),
                0.55,
            );
            let _ = draw_text(&mut cv, face, line, px_title, lx, baseline, (255, 255, 255), 1.0);
        }
    }

    // 8) 盾牌数字：全球解锁百分比（金色衬线体）
    if let Some(face) = scene.fonts.number.get() {
        let text = content.percent_text();
        let px = 13.0 * s;
        let w = face.width(&text, px);
        let cx = card_x + 267.0 * s;
        let cy = card_y + 46.5 * s;
        let (asc, desc) = face.ascent_descent(px);
        let baseline = cy + (asc + desc) * 0.5;
        let _ = draw_text(
            &mut cv,
            face,
            &text,
            px,
            cx - w / 2.0,
            baseline + 1.2 * s,
            (0, 0, 0),
            0.90,
        );
        let _ = draw_text(
            &mut cv,
            face,
            &text,
            px,
            cx - w / 2.0 + 0.8 * s,
            baseline + 0.6 * s,
            (0, 0, 0),
            0.45,
        );
        let _ = draw_text(
            &mut cv,
            face,
            &text,
            px,
            cx - w / 2.0,
            baseline,
            (255, 209, 0),
            1.0,
        );
    }

    // 9) 扫光（加色，从卡面左侧扫向右侧 240px）
    if let Some((dx, sa)) = shine_state(t) {
        if sa > 0.0 {
            draw_img(
                &mut cv,
                &scene.assets.shine,
                card_x + 5.0 * s + dx * s,
                card_y + 8.0 * s,
                67.0 * s,
                85.0 * s,
                sa,
                true,
            );
        }
    }

    // 10) 整体淡入淡出
    if life < 0.999 {
        for v in cv.data.iter_mut() {
            *v = (*v as f32 * life).clamp(0.0, 255.0) as u8;
        }
    }
    cv
}

/* ============================================================================
 *  Windows 分层窗口实现
 * ========================================================================== */

#[cfg(windows)]
mod imp {
    use super::*;
    use std::sync::mpsc::Receiver;
    use std::time::{Duration, Instant};
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
    use windows_sys::Win32::Graphics::Gdi::{
        CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, GetMonitorInfoW,
        MonitorFromPoint, MonitorFromWindow, ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER,
        BLENDFUNCTION, DIB_RGB_COLORS, HBITMAP, HDC, HGDIOBJ, MONITORINFO, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTOPRIMARY, BI_RGB,
    };
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::HiDpi::GetDpiForSystem;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DispatchMessageW, GetForegroundWindow, PeekMessageW,
        RegisterClassW, ShowWindow, TranslateMessage, UpdateLayeredWindow, MSG, PM_REMOVE,
        SW_HIDE, SW_SHOWNOACTIVATE, ULW_ALPHA, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE,
        WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
    };


    unsafe extern "system" fn wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// 前台窗口所在显示器的 (整屏 rcMonitor, 工作区 rcWork)；没有前台窗口时退回主显示器
    fn monitor_rects() -> (RECT, RECT) {
        unsafe {
            let fg = GetForegroundWindow();
            let mon = if fg.is_null() {
                MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY)
            } else {
                MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST)
            };
            if !mon.is_null() {
                let mut mi: MONITORINFO = std::mem::zeroed();
                mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
                if GetMonitorInfoW(mon, &mut mi) != 0 {
                    return (mi.rcMonitor, mi.rcWork);
                }
            }
            let fb = RECT {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1080,
            };
            (fb, fb)
        }
    }

    /// 按设置计算弹窗左上角（以卡片可视边缘对齐，而非含发光留白的窗口边缘）
    fn compute_pos(work: RECT, s: f32, position: &str) -> (i32, i32) {
        let card_w = CARD_W * s;
        let card_h = CARD_H * s;
        let margin = 24.0 * s;
        let left = work.left as f32;
        let top = work.top as f32;
        let right = work.right as f32;
        let bottom = work.bottom as f32;
        let (card_left, card_top) = match position {
            "bottom-center" => (
                (left + right - card_w) / 2.0,
                bottom - card_h - 70.0 * s,
            ),
            "top-right" => (right - card_w - margin, top + margin),
            "top-left" => (left + margin, top + margin),
            _ => (right - card_w - margin, bottom - card_h - margin),
        };
        (
            (card_left - CARD_X * s).round() as i32,
            (card_top - CARD_Y * s).round() as i32,
        )
    }

    struct Layer {
        hwnd: HWND,
        hdc_screen: HDC,
        hdc_mem: HDC,
        hbmp: HBITMAP,
        old: HGDIOBJ,
        bits: *mut u8,
        w: i32,
        h: i32,
    }

    impl Layer {
        fn new(hwnd: HWND) -> Self {
            let hdc_screen = unsafe { GetDC(std::ptr::null_mut()) };
            let hdc_mem = unsafe { CreateCompatibleDC(hdc_screen) };
            Layer {
                hwnd,
                hdc_screen,
                hdc_mem,
                hbmp: std::ptr::null_mut(),
                old: std::ptr::null_mut(),
                bits: std::ptr::null_mut(),
                w: 0,
                h: 0,
            }
        }

        fn ensure(&mut self, w: usize, h: usize) {
            if self.w == w as i32 && self.h == h as i32 && !self.bits.is_null() {
                return;
            }
            unsafe {
                if !self.hbmp.is_null() {
                    SelectObject(self.hdc_mem, self.old);
                    DeleteObject(self.hbmp as HGDIOBJ);
                    self.hbmp = std::ptr::null_mut();
                    self.bits = std::ptr::null_mut();
                }
                let mut bmi: BITMAPINFO = std::mem::zeroed();
                bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
                bmi.bmiHeader.biWidth = w as i32;
                bmi.bmiHeader.biHeight = -(h as i32); // 自上而下
                bmi.bmiHeader.biPlanes = 1;
                bmi.bmiHeader.biBitCount = 32;
                bmi.bmiHeader.biCompression = BI_RGB;
                let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
                let hbmp = CreateDIBSection(
                    self.hdc_screen,
                    &bmi,
                    DIB_RGB_COLORS,
                    &mut bits,
                    std::ptr::null_mut(),
                    0,
                );
                if hbmp.is_null() || bits.is_null() {
                    return;
                }
                self.old = SelectObject(self.hdc_mem, hbmp as HGDIOBJ);
                self.hbmp = hbmp;
                self.bits = bits as *mut u8;
                self.w = w as i32;
                self.h = h as i32;
            }
        }

        fn present(&mut self, canvas: &Canvas, x: i32, y: i32) {
            self.ensure(canvas.w, canvas.h);
            if self.bits.is_null() {
                return;
            }
            unsafe {
                let src = &canvas.data;
                let n = canvas.w * canvas.h;
                for i in 0..n {
                    let s = i * 4;
                    let d = self.bits.add(s);
                    *d = src[s + 2]; // B
                    *d.add(1) = src[s + 1]; // G
                    *d.add(2) = src[s]; // R
                    *d.add(3) = src[s + 3]; // A（已预乘）
                }
                let pt_dst = POINT { x, y };
                let size = SIZE {
                    cx: canvas.w as i32,
                    cy: canvas.h as i32,
                };
                let pt_src = POINT { x: 0, y: 0 };
                let blend = BLENDFUNCTION {
                    BlendOp: 0, // AC_SRC_OVER
                    BlendFlags: 0,
                    SourceConstantAlpha: 255,
                    AlphaFormat: 1, // AC_SRC_ALPHA
                };
                UpdateLayeredWindow(
                    self.hwnd,
                    self.hdc_screen,
                    &pt_dst,
                    &size,
                    self.hdc_mem,
                    &pt_src,
                    0,
                    &blend,
                    ULW_ALPHA,
                );
            }
        }
    }

    impl Drop for Layer {
        fn drop(&mut self) {
            unsafe {
                if !self.hbmp.is_null() {
                    SelectObject(self.hdc_mem, self.old);
                    DeleteObject(self.hbmp as HGDIOBJ);
                }
                if !self.hdc_mem.is_null() {
                    DeleteDC(self.hdc_mem);
                }
                if !self.hdc_screen.is_null() {
                    ReleaseDC(std::ptr::null_mut(), self.hdc_screen);
                }
            }
        }
    }

    /// 一条正在展示的成就的截图任务：弹窗出现瞬间抓好桌面，等动画到最佳帧再合成保存
    struct ShotJob {
        dir: PathBuf,
        title: String,
        mon: RECT,
        cap: Option<(i32, i32, Vec<u8>)>,
        saved: bool,
    }

    struct Active {
        content: ToastContent,
        icon: Option<Img>,
        style: Style,
        scale: f32,
        bg_opacity: f32,
        start: Instant,
        x: i32,
        y: i32,
        shown: bool,
        shot: Option<ShotJob>,
    }

    pub fn run(rx: Receiver<ToastRequest>) {
        unsafe {
            let hinst = GetModuleHandleW(std::ptr::null());
            let class_name = wide("PcgmAchievementToast");
            let wc = WNDCLASSW {
                style: 0,
                lpfnWndProc: Some(wnd_proc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: hinst,
                hIcon: std::ptr::null_mut(),
                hCursor: std::ptr::null_mut(),
                hbrBackground: std::ptr::null_mut(),
                lpszMenuName: std::ptr::null(),
                lpszClassName: class_name.as_ptr(),
            };
            let _ = RegisterClassW(&wc);
            let title = wide("PC Game Master Achievement");
            let hwnd = CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT,
                class_name.as_ptr(),
                title.as_ptr(),
                WS_POPUP,
                0,
                0,
                400,
                171,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                hinst,
                std::ptr::null_mut(),
            );
            if hwnd.is_null() {
                crate::log::log("toast", "创建成就弹窗分层窗口失败，成就弹窗不可用");
                return;
            }
            // 场景（贴图 + 字体）延迟到首次弹窗时才加载，空闲 / 游戏运行时不占用
            let mut scene: Option<Scene> = None;
            let mut layer = Layer::new(hwnd);
            let mut queue: VecDeque<ToastRequest> = VecDeque::new();
            let mut active: Option<Active> = None;
            let mut msg: MSG = std::mem::zeroed();
            loop {
                while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                while let Ok(req) = rx.try_recv() {
                    if queue.len() >= 3 {
                        queue.pop_front();
                    }
                    queue.push_back(req);
                }
                if active.is_none() {
                    if let Some(req) = queue.pop_front() {
                        let dpi = {
                            let d = GetDpiForSystem();
                            if d == 0 {
                                96
                            } else {
                                d
                            }
                        };
                        let s = (req.scale.clamp(0.5, 2.5) * dpi as f32 / 96.0).clamp(0.5, 3.0);
                        let icon = req.icon.as_ref().and_then(|b| decode_image(b));
                        let (mon, work) = monitor_rects();
                        let (x, y) = compute_pos(work, s, &req.position);
                        // 自动截图：此刻弹窗窗口尚未显示（或已隐藏），抓到的就是纯游戏画面
                        let shot = req.shot_dir.map(|dir| {
                            let w = mon.right - mon.left;
                            let h = mon.bottom - mon.top;
                            let cap = crate::shots::capture_rect(mon.left, mon.top, w, h);
                            if cap.is_none() {
                                crate::log::log("shot", "屏幕抓取失败，本条成就不会保存截图");
                            }
                            ShotJob {
                                dir,
                                title: req.title.clone(),
                                mon,
                                cap: cap.map(|d| (w, h, d)),
                                saved: false,
                            }
                        });
                        active = Some(Active {
                            content: ToastContent {
                                label: req.label,
                                title: req.title,
                                desc: req.desc,
                                percent: req.percent,
                            },
                            icon,
                            style: req.style,
                            scale: s,
                            bg_opacity: req.bg_opacity.clamp(0.0, 1.0),
                            start: Instant::now(),
                            x,
                            y,
                            shown: false,
                            shot,
                        });
                    }
                }
                let mut finished = false;
                if let Some(a) = active.as_mut() {
                    let t = a.start.elapsed().as_secs_f32();
                    if t >= TOTAL + 0.05 {
                        finished = true;
                    } else {
                        let scene = scene.get_or_insert_with(Scene::load);
                        let canvas = render_scene(
                            scene,
                            &a.content,
                            a.icon.as_ref(),
                            t,
                            a.scale,
                            a.style,
                            a.bg_opacity,
                        );
                        if !a.shown {
                            ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                            a.shown = true;
                        }
                        layer.present(&canvas, a.x, a.y);
                        if let Some(job) = a.shot.as_mut() {
                            if !job.saved && t >= CAPTURE_AT {
                                job.saved = true;
                                if let Some((w, h, data)) = job.cap.take() {
                                    let rgba = composite_capture(
                                        data,
                                        w as usize,
                                        h as usize,
                                        &canvas,
                                        a.x - job.mon.left,
                                        a.y - job.mon.top,
                                    );
                                    let path = crate::shots::next_shot_path(&job.dir, &job.title);
                                    std::thread::spawn(move || {
                                        if crate::shots::save_png(&path, w as u32, h as u32, &rgba) {
                                            crate::log::log(
                                                "shot",
                                                &format!("成就截图已保存 {}", path.display()),
                                            );
                                        } else {
                                            crate::log::log(
                                                "shot",
                                                &format!("成就截图保存失败 {}", path.display()),
                                            );
                                        }
                                    });
                                }
                            }
                        }
                        std::thread::sleep(Duration::from_millis(4));
                    }
                } else {
                    std::thread::sleep(Duration::from_millis(20));
                }
                if finished {
                    ShowWindow(hwnd, SW_HIDE);
                    active = None;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn save_preview(cv: &Canvas, name: &str) {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target").join("toast-test");
        let _ = std::fs::create_dir_all(&dir);
        // 合成到暗色渐变背景上，便于肉眼检查透明区域与发光
        let mut rgb = Vec::with_capacity(cv.w * cv.h * 3);
        for y in 0..cv.h {
            for x in 0..cv.w {
                let di = (y * cv.w + x) * 4;
                let a = cv.data[di + 3] as f32 / 255.0;
                let bg = (
                    26.0 + 18.0 * (y as f32 / cv.h as f32),
                    32.0 + 20.0 * (y as f32 / cv.h as f32),
                    46.0 + 24.0 * (y as f32 / cv.h as f32),
                );
                // 预乘 RGBA 直接叠加到不透明背景
                let r = (cv.data[di] as f32 + bg.0 * (1.0 - a)).clamp(0.0, 255.0) as u8;
                let g = (cv.data[di + 1] as f32 + bg.1 * (1.0 - a)).clamp(0.0, 255.0) as u8;
                let b = (cv.data[di + 2] as f32 + bg.2 * (1.0 - a)).clamp(0.0, 255.0) as u8;
                rgb.extend_from_slice(&[r, g, b]);
            }
        }
        let path = dir.join(name);
        let _ = image::save_buffer(&path, &rgb, cv.w as u32, cv.h as u32, image::ColorType::Rgb8);
    }

    fn sample_content() -> ToastContent {
        ToastContent {
            label: "获得成就".into(),
            title: "声名远扬".into(),
            desc: "完成一次看似不可能的挑战".into(),
            percent: Some(10.0),
        }
    }

    #[test]
    fn renders_wow_toast_frames() {
        let mut scene = Scene::load();
        assert!(scene.fonts.title.get().is_some(), "需要系统楷体或微软雅黑字体");
        let icon_img = decode_image(include_bytes!("../assets/wow/sample-icon.png")).unwrap();
        let content = sample_content();
        let steady = render_scene(&mut scene, &content, Some(&icon_img), 2.0, 2.0, Style::Wow, 1.0);
        assert_eq!(steady.w, 800);
        assert_eq!(steady.h, 342);
        save_preview(&steady, "steady.png");
        let flash = render_scene(&mut scene, &content, Some(&icon_img), 0.55, 2.0, Style::Wow, 1.0);
        save_preview(&flash, "flash.png");
        let fade = render_scene(&mut scene, &content, Some(&icon_img), 0.08, 2.0, Style::Wow, 1.0);
        save_preview(&fade, "fadein.png");
        // 长标题两行 + 无图兜底 + 无百分比
        let long = ToastContent {
            label: "获得成就".into(),
            title: "Master of the Entirely Unnecessary Grind".into(),
            desc: String::new(),
            percent: Some(4.7),
        };
        let img = render_scene(&mut scene, &long, None, 2.2, 2.0, Style::Wow, 1.0);
        save_preview(&img, "long-fallback.png");
    }

    fn alpha_pixels(cv: &Canvas) -> usize {
        cv.data.chunks_exact(4).filter(|p| p[3] > 16).count()
    }

    #[test]
    fn renders_platform_styles() {
        let mut scene = Scene::load();
        assert!(scene.fonts.ui.get().is_some() && scene.fonts.ui_bold.get().is_some(), "需要微软雅黑或 Segoe UI 字体");
        let icon_img = decode_image(include_bytes!("../assets/wow/sample-icon.png")).unwrap();
        let content = sample_content();
        for style in [Style::Xbox, Style::PlayStation, Style::Steam, Style::Nintendo] {
            let key = style.key();
            let steady = render_scene(&mut scene, &content, Some(&icon_img), 2.0, 2.0, style, 1.0);
            assert_eq!((steady.w, steady.h), (800, 342));
            assert!(alpha_pixels(&steady) > 20_000, "{} 样式应绘制出卡片", key);
            save_preview(&steady, &format!("style-{}.png", key));
            // 入场动画各阶段都应能正常渲染（不 panic、不全空）
            for t in [0.05f32, 0.12, 0.25, 0.4] {
                let f = render_scene(&mut scene, &content, Some(&icon_img), t, 1.0, style, 1.0);
                assert_eq!((f.w, f.h), (400, 171));
            }
            // 无图 + 无描述 + 长标题 + 无百分比
            let long = ToastContent {
                label: format!("{} 成就解锁", key.to_uppercase()),
                title: "Master of the Entirely Unnecessary Grind".into(),
                desc: String::new(),
                percent: None,
            };
            let img = render_scene(&mut scene, &long, None, 2.0, 2.0, style, 1.0);
            save_preview(&img, &format!("style-{}-fallback.png", key));
            assert!(alpha_pixels(&img) > 20_000);
        }
    }

    fn alpha_sum(cv: &Canvas) -> u64 {
        cv.data.chunks_exact(4).map(|p| p[3] as u64).sum()
    }

    #[test]
    fn background_opacity_scales_card_only() {
        let mut scene = Scene::load();
        assert!(scene.fonts.title.get().is_some() && scene.fonts.ui.get().is_some());
        let icon_img = decode_image(include_bytes!("../assets/wow/sample-icon.png")).unwrap();
        let content = sample_content();
        for style in [Style::Wow, Style::Xbox, Style::PlayStation, Style::Steam, Style::Nintendo] {
            let full = alpha_sum(&render_scene(&mut scene, &content, Some(&icon_img), 2.0, 2.0, style, 1.0));
            let half = alpha_sum(&render_scene(&mut scene, &content, Some(&icon_img), 2.0, 2.0, style, 0.5));
            let zero = alpha_sum(&render_scene(&mut scene, &content, Some(&icon_img), 2.0, 2.0, style, 0.0));
            assert!(full > 0, "{:?} 渲染为空", style);
            // 0% 时仍保留图标 / 文字 / 盾牌，但背景像素完全透明
            assert!(zero > 0 && zero * 100 < full * 35, "{:?} 0% 应只剩前景元素: full={} zero={}", style, full, zero);
            // 50% 时总不透明度应明显低于 100%，且高于 0%
            assert!(half * 100 < full * 80 && half * 100 > full * 25, "{:?} 50% 比例异常: full={} half={}", style, full, half);
        }
        // 导出两张对照图便于肉眼检查（魔兽 50% / Xbox 50%）
        save_preview(&render_scene(&mut scene, &content, Some(&icon_img), 2.0, 2.0, Style::Wow, 0.5), "opacity-wow-50.png");
        save_preview(&render_scene(&mut scene, &content, Some(&icon_img), 2.0, 2.0, Style::Xbox, 0.5), "opacity-xbox-50.png");
        save_preview(&render_scene(&mut scene, &content, Some(&icon_img), 2.0, 2.0, Style::Wow, 0.0), "opacity-wow-0.png");
    }

    #[test]
    fn style_parse_and_platform_auto() {
        assert_eq!(Style::parse("wow"), Style::Wow);
        assert_eq!(Style::parse("XBOX"), Style::Xbox);
        assert_eq!(Style::parse("ps5"), Style::PlayStation);
        assert_eq!(Style::parse("switch"), Style::Nintendo);
        assert_eq!(Style::parse("unknown"), Style::Wow);
        assert_eq!(Style::parse_setting("auto", "steam"), Style::Steam);
        assert_eq!(Style::parse_setting("auto", "xbox"), Style::Xbox);
        assert_eq!(Style::parse_setting("auto", "playstation"), Style::PlayStation);
        assert_eq!(Style::parse_setting("auto", "nintendo"), Style::Nintendo);
        assert_eq!(Style::parse_setting("auto", "epic"), Style::Xbox);
        assert_eq!(Style::parse_setting("playstation", "steam"), Style::PlayStation);
    }

    #[test]
    fn platform_motion_settles_and_unfolds() {
        // 入场动画结束后，各风格都应落在最终位置（无残留位移）
        for style in [Style::Xbox, Style::PlayStation, Style::Steam, Style::Nintendo] {
            let (dx, dy, alpha, clip) = motion_state(style, 1.0, 1.0);
            assert!(dx.abs() < 0.01 && dy.abs() < 0.01, "{:?} 残留位移", style);
            assert!((alpha - 1.0).abs() < 1e-6, "{:?} 透明度", style);
            if let Some((y0, y1)) = clip {
                let c = CARD2_Y + CARD2_H * 0.5;
                assert!(y0 < c - CARD2_H * 0.5 && y1 > c + CARD2_H * 0.5);
            }
        }
        // Xbox 展开：起始时可见高度小于卡片高度
        let (_, _, a0, clip0) = motion_state(Style::Xbox, 0.05, 1.0);
        assert!(a0 < 1.0);
        let (y0, y1) = clip0.unwrap();
        assert!(y1 - y0 < CARD2_H * 0.8);
        // PlayStation 起始在卡片上方
        let (_, dy_ps, _, _) = motion_state(Style::PlayStation, 0.03, 1.0);
        assert!(dy_ps < -5.0);
        // Steam 起始在右侧
        let (dx_st, _, _, _) = motion_state(Style::Steam, 0.03, 1.0);
        assert!(dx_st > 5.0);
    }

    #[test]
    fn composite_capture_puts_toast_over_background() {
        let canvas = Canvas::new(8, 8);
        let bg = vec![40u8; 8 * 8 * 4];
        // 在 (1,2) 处放一个完全不透明的红点（预乘 RGBA）
        let mut canvas = canvas;
        let i = (2 * 8 + 1) * 4;
        canvas.data[i] = 255;
        canvas.data[i + 3] = 255;
        let out = composite_capture(bg, 8, 8, &canvas, 0, 0);
        let di = (2 * 8 + 1) * 4;
        assert_eq!(&out[di..di + 4], &[255, 0, 0, 255]);
        // 未覆盖的像素保持背景
        assert_eq!(&out[0..4], &[40, 40, 40, 40]);
        // 半透明像素做 alpha 合成
        let mut half = Canvas::new(8, 8);
        let hi = (0 * 8 + 0) * 4;
        half.data[hi] = 128; // 预乘红 50%
        half.data[hi + 3] = 128;
        let out2 = composite_capture(vec![0u8; 8 * 8 * 4], 8, 8, &half, 0, 0);
        assert_eq!(out2[0], 128);
        assert_eq!(out2[3], 255);
    }

    #[test]
    fn truncates_single_line_titles() {
        let mut face = load_system_font(&["msyh.ttc", "simsun.ttc"], 0).unwrap();
        let s = truncate_line(&mut face, "声名远扬", 29.0, 468.0);
        assert_eq!(s, "声名远扬");
        let long = truncate_line(&mut face, "Master of the Entirely Unnecessary Grind", 29.0, 468.0);
        assert!(long.ends_with('…'));
        assert!(face.width(&long, 29.0) <= 468.5);
    }

    #[test]
    fn timeline_values_match_wow() {
        assert!((lifecycle_alpha(0.0) - 0.0).abs() < 1e-6);
        assert!((lifecycle_alpha(0.1) - 0.5).abs() < 1e-6);
        assert!((lifecycle_alpha(2.0) - 1.0).abs() < 1e-6);
        assert!((lifecycle_alpha(4.2) - 1.0).abs() < 1e-6);
        assert!(lifecycle_alpha(4.3) < 1.0 && lifecycle_alpha(4.3) > 0.9);
        assert!((lifecycle_alpha(TOTAL) - 0.0).abs() < 1e-6);
        let peak = glow_alpha(GLOW_START + GLOW_DUR * 0.26);
        assert!((peak - 0.6).abs() < 1e-4);
        let (dx_end, _) = shine_state(SHINE_START + SHINE_DUR * 0.9999).unwrap();
        assert!((dx_end - 240.0).abs() < 0.1);
    }

    #[test]
    fn wraps_chinese_and_english_titles() {
        let mut face = load_system_font(&["simkai.ttf", "msyh.ttc", "simsun.ttc"], 0).unwrap();
        let lines = wrap_title(&mut face, "声名远扬", 30.0, 310.0, 2);
        assert_eq!(lines, vec!["声名远扬".to_string()]);
        let lines = wrap_title(
            &mut face,
            "Master of the Entirely Unnecessary Grind",
            30.0,
            310.0,
            2,
        );
        assert_eq!(lines.len(), 2);
        assert!(lines[1].ends_with('…'), "超长标题应以省略号截断: {:?}", lines);
        let lines = wrap_title(&mut face, "一个非常非常非常非常非常非常非常长的中文成就名称", 30.0, 310.0, 2);
        assert_eq!(lines.len(), 2);
        assert!(lines[1].ends_with('…'));
    }
}

