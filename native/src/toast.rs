//! 魔兽风格成就弹窗（Windows 原生实现）。
//!
//! - 渲染：纯软件光栅（自研合成器 + `fontdue` 字形光栅），不依赖 WebView2 / GPU 上下文；
//! - 窗口：独立 Win32 分层窗口（`WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW |
//!   WS_EX_NOACTIVATE | WS_EX_TRANSPARENT`），用 `UpdateLayeredWindow` 提交预乘 RGBA 位图。
//!   它与主窗口最小化 / 内存回收完全无关，游戏运行时主窗口收起也照样弹；
//! - 视觉：按《魔兽世界》正式服成就提示条 1:1 复刻（310×101 卡面 + 74×74 图标框 +
//!   62×55 金翼盾牌 + 400×171 发光 + 67×85 扫光），盾牌数字 = 全球解锁百分比；
//! - 时序：0.2s 淡入 → 4.05s 停留 → 1.5s 淡出；发光 0.76s（峰值 0.6）、扫光 0.85s 右移 240px。

use std::collections::{HashMap, VecDeque};
use std::sync::mpsc::{self, Sender};
use std::sync::OnceLock;

/// 一条待展示的成就弹窗
#[derive(Debug, Clone)]
pub struct ToastRequest {
    pub title: String,
    pub percent: Option<f32>,
    pub label: String,
    pub icon: Option<Vec<u8>>,
    pub position: String,
    pub scale: f32,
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

/// 弹出真实解锁的成就（label 为「获得成就」）
pub fn show(title: &str, percent: Option<f32>, icon: Option<Vec<u8>>, position: &str, scale: f32) {
    let _ = sender().send(ToastRequest {
        title: title.to_string(),
        percent,
        label: "获得成就".to_string(),
        icon,
        position: position.to_string(),
        scale,
    });
}

/// 设置页「预览弹窗」：用内置示例图标与「声名远扬 / 10%」展示完整动画
pub fn preview(position: &str, scale: f32) {
    let _ = sender().send(ToastRequest {
        title: "声名远扬".to_string(),
        percent: Some(10.0),
        label: "获得成就".to_string(),
        icon: Some(include_bytes!("../assets/wow/sample-icon.png").to_vec()),
        position: position.to_string(),
        scale,
    });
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
    if dw <= 0.0 || dh <= 0.0 || alpha <= 0.0 || img.w == 0 || img.h == 0 {
        return;
    }
    let x0 = dx.floor().max(0.0) as i32;
    let y0 = dy.floor().max(0.0) as i32;
    let x1 = (dx + dw).ceil().min(cv.w as f32) as i32;
    let y1 = (dy + dh).ceil().min(cv.h as f32) as i32;
    let exact = (dw - img.w as f32).abs() < 0.001
        && (dh - img.h as f32).abs() < 0.001
        && (dx - dx.round()).abs() < 0.001
        && (dy - dy.round()).abs() < 0.001;
    let ox = dx.round() as i32;
    let oy = dy.round() as i32;
    for py in y0..y1 {
        for px in x0..x1 {
            let di = ((py as usize) * cv.w + px as usize) * 4;
            if exact {
                let ix = px - ox;
                let iy = py - oy;
                if ix < 0 || iy < 0 || ix >= img.w as i32 || iy >= img.h as i32 {
                    continue;
                }
                let si = ((iy as usize) * img.w + ix as usize) * 4;
                let sr = img.data[si] as f32 * alpha;
                let sg = img.data[si + 1] as f32 * alpha;
                let sb = img.data[si + 2] as f32 * alpha;
                let sa = img.data[si + 3] as f32 * alpha;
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
                let sr = s[0] * alpha;
                let sg = s[1] * alpha;
                let sb = s[2] * alpha;
                let sa = s[3] * alpha;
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

use fontdue::{Font, FontSettings, Metrics};

struct Face {
    font: Font,
    cache: HashMap<(char, u32), (Metrics, Vec<u8>)>,
}

impl Face {
    fn new(font: Font) -> Self {
        Face {
            font,
            cache: HashMap::new(),
        }
    }
    fn key(ch: char, px: f32) -> (char, u32) {
        (ch, (px * 4.0).round().max(1.0) as u32)
    }
    fn cached(&mut self, ch: char, px: f32) -> &(Metrics, Vec<u8>) {
        let key = Self::key(ch, px);
        if !self.cache.contains_key(&key) {
            let size = key.1 as f32 / 4.0;
            let raster = self.font.rasterize(ch, size);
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
        match self.font.horizontal_line_metrics(px) {
            Some(m) => (m.ascent, m.descent),
            None => (px * 0.88, -px * 0.24),
        }
    }
}

fn load_system_font(names: &[&str], collection_index: u32) -> Option<Face> {
    for name in names {
        let path = std::path::Path::new("C:\\Windows\\Fonts").join(name);
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        let settings = FontSettings {
            collection_index,
            ..Default::default()
        };
        if let Ok(font) = Font::from_bytes(bytes, settings) {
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
            let gy = (baseline - (m.ymin + m.height as i32) as f32).round() as i32;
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

struct Assets {
    frame: Img,
    iconframe: Img,
    shield: Img,
    glow: Img,
    shine: Img,
}

struct Fonts {
    title: Option<Face>,
    number: Option<Face>,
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
            title: load_system_font(&["simkai.ttf", "msyh.ttc", "simsun.ttc"], 0),
            number: load_system_font(
                &["palab.ttf", "pala.ttf", "georgia.ttf", "simkai.ttf", "msyh.ttc"],
                0,
            ),
        };
        Scene { assets, fonts }
    }
}

/// 弹窗内容（一条成就）
pub struct ToastContent {
    pub label: String,
    pub title: String,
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
) -> Canvas {
    let s = scale.clamp(0.5, 3.0);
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
    let ga = glow_alpha(t);
    if ga > 0.0 {
        draw_img(&mut cv, &scene.assets.glow, 0.0, 0.0, WIN_W * s, WIN_H * s, ga, true);
    }

    // 2) 底框（310×101 整图）
    draw_img(
        &mut cv,
        &scene.assets.frame,
        card_x,
        card_y,
        CARD_W * s,
        CARD_H * s,
        1.0,
        false,
    );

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
    if let Some(face) = scene.fonts.title.as_mut() {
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
    if let Some(face) = scene.fonts.number.as_mut() {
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

    /// 当前前台窗口所在显示器的工作区（任务栏之外）；没有前台窗口时退回主显示器
    fn work_area() -> RECT {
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
                    return mi.rcWork;
                }
            }
            RECT {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1080,
            }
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

    struct Active {
        content: ToastContent,
        icon: Option<Img>,
        scale: f32,
        start: Instant,
        x: i32,
        y: i32,
        shown: bool,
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
            let mut scene = Scene::load();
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
                        let work = work_area();
                        let (x, y) = compute_pos(work, s, &req.position);
                        active = Some(Active {
                            content: ToastContent {
                                label: req.label,
                                title: req.title,
                                percent: req.percent,
                            },
                            icon,
                            scale: s,
                            start: Instant::now(),
                            x,
                            y,
                            shown: false,
                        });
                    }
                }
                let mut finished = false;
                if let Some(a) = active.as_mut() {
                    let t = a.start.elapsed().as_secs_f32();
                    if t >= TOTAL + 0.05 {
                        finished = true;
                    } else {
                        let canvas = render_scene(&mut scene, &a.content, a.icon.as_ref(), t, a.scale);
                        if !a.shown {
                            ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                            a.shown = true;
                        }
                        layer.present(&canvas, a.x, a.y);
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

    #[test]
    fn renders_wow_toast_frames() {
        let mut scene = Scene::load();
        assert!(scene.fonts.title.is_some(), "需要系统楷体或微软雅黑字体");
        let icon_img = decode_image(include_bytes!("../assets/wow/sample-icon.png")).unwrap();
        let content = ToastContent {
            label: "获得成就".into(),
            title: "声名远扬".into(),
            percent: Some(10.0),
        };
        let steady = render_scene(&mut scene, &content, Some(&icon_img), 2.0, 2.0);
        assert_eq!(steady.w, 800);
        assert_eq!(steady.h, 342);
        save_preview(&steady, "steady.png");
        let flash = render_scene(&mut scene, &content, Some(&icon_img), 0.55, 2.0);
        save_preview(&flash, "flash.png");
        let fade = render_scene(&mut scene, &content, Some(&icon_img), 0.08, 2.0);
        save_preview(&fade, "fadein.png");
        // 长标题两行 + 无图兜底 + 无百分比
        let long = ToastContent {
            label: "获得成就".into(),
            title: "Master of the Entirely Unnecessary Grind".into(),
            percent: Some(4.7),
        };
        let img = render_scene(&mut scene, &long, None, 2.2, 2.0);
        save_preview(&img, "long-fallback.png");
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
