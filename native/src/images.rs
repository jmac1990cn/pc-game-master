//! 图片纹理缓存：把本地封面/背景/徽标解码为 egui 纹理，按 LRU 控制显存/内存占用。

use egui::{Context, TextureHandle, TextureId, TextureOptions};
use std::collections::HashMap;
use std::path::Path;

/// 把游戏列表里的 `pcm://` 本地地址（或本地路径、file://）还原成磁盘路径；远程地址返回 None
pub fn pcm_url_to_path(u: &str) -> Option<String> {
    if u.is_empty() {
        return None;
    }
    if let Some(rest) = u
        .strip_prefix("http://pcm.localhost/")
        .or_else(|| u.strip_prefix("https://pcm.localhost/"))
    {
        return Some(crate::games::percent_decode(rest));
    }
    if u.starts_with("http://") || u.starts_with("https://") {
        return None;
    }
    if crate::games::is_local_path(u) {
        let p = crate::games::strip_file_scheme(u);
        return Some(p);
    }
    None
}

struct Entry {
    tex: TextureHandle,
    bytes: usize,
    used: u64,
    w: u32,
    h: u32,
}

pub struct ImageCache {
    entries: HashMap<String, Entry>,
    tick: u64,
    bytes: usize,
    limit_bytes: usize,
}

impl ImageCache {
    pub fn new() -> Self {
        ImageCache {
            entries: HashMap::new(),
            tick: 0,
            bytes: 0,
            // 原生版内存本来就低，给图片纹理留 96MB 上限（超出按最近最少使用淘汰）
            limit_bytes: 96 * 1024 * 1024,
        }
    }

    pub fn begin_frame(&mut self) {
        self.tick = self.tick.wrapping_add(1);
    }

    pub fn clear_big(&mut self) {
        self.entries.clear();
        self.bytes = 0;
    }

    /// 取（必要时解码加载）一张图；path 可以是 pcm 地址、本地路径或 file://
    pub fn get(&mut self, ctx: &Context, url_or_path: &str, max_w: u32, max_h: u32) -> Option<(TextureId, [u32; 2])> {
        let path = pcm_url_to_path(url_or_path)?;
        // 缓存键统一用 `/`：同一文件可能以正斜杠 / 反斜杠两种路径写法传入（如背景补全前后），
        // 不归一会缓存未命中，导致同一张背景图每帧重复解码 + 上传纹理
        let key_path = path.replace('\\', "/");
        let key = format!("{}|{}x{}", key_path, max_w, max_h);
        let tick = self.tick;
        if let Some(e) = self.entries.get_mut(&key) {
            e.used = tick;
            return Some((e.tex.id(), [e.w, e.h]));
        }
        let p = Path::new(&path);
        if !p.is_file() {
            return None;
        }
        let bytes = std::fs::read(p).ok()?;
        let mut img = image::load_from_memory(&bytes).ok()?.to_rgba8();
        let (w, h) = img.dimensions();
        if w > max_w || h > max_h {
            let scale = (max_w as f32 / w as f32).min(max_h as f32 / h as f32);
            let nw = ((w as f32 * scale).round() as u32).max(1);
            let nh = ((h as f32 * scale).round() as u32).max(1);
            img = image::imageops::resize(&img, nw, nh, image::imageops::FilterType::Triangle);
        }
        let (w, h) = img.dimensions();
        let color = egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], img.as_raw());
        let tex = ctx.load_texture(format!("img-{}", &key), color, TextureOptions::LINEAR);
        let cost = (w as usize) * (h as usize) * 4;
        self.bytes += cost;
        self.entries.insert(
            key.clone(),
            Entry {
                tex,
                bytes: cost,
                used: tick,
                w,
                h,
            },
        );
        self.evict_if_needed();
        self.entries.get(&key).map(|e| (e.tex.id(), [e.w, e.h]))
    }

    fn evict_if_needed(&mut self) {
        if self.bytes <= self.limit_bytes {
            return;
        }
        let tick = self.tick;
        let mut items: Vec<(String, u64, usize)> =
            self.entries.iter().map(|(k, e)| (k.clone(), e.used, e.bytes)).collect();
        items.sort_by_key(|x| x.1);
        let target = self.limit_bytes * 3 / 4;
        for (k, used, sz) in items {
            if self.bytes <= target {
                break;
            }
            if used == tick {
                continue;
            }
            if self.entries.remove(&k).is_some() {
                self.bytes = self.bytes.saturating_sub(sz);
            }
        }
    }
}
