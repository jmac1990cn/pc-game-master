//! 成就自动截图：目录解析、屏幕抓取与 PNG 保存。
//!
//! 截图保存在独立目录：`<用户图片目录>\PC Game Master\成就截图\<游戏名>\`
//! 文件名：`<YYYYMMDD-HHMMSS>_<成就名>.png`（重名自动追加 `_2`、`_3`…）。

use std::path::{Path, PathBuf};

/// 根目录名（位于「图片」下）
const ROOT_PARENT: &str = "PC Game Master";
const ROOT_NAME: &str = "成就截图";
/// 没有游戏名时的兜底文件夹
pub const FALLBACK_GAME: &str = "其他游戏";

/// 把任意文本清洗为合法的 Windows 文件/文件夹名（并限制长度，避免路径过长）
pub fn sanitize_name(input: &str) -> String {
    let mut out = String::new();
    for ch in input.trim().chars() {
        let bad = ch.is_control()
            || matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*');
        let c = if bad { ' ' } else { ch };
        // 连续空白合并为一个空格
        if c == ' ' && (out.is_empty() || out.ends_with(' ')) {
            continue;
        }
        out.push(c);
    }
    // 去掉首尾空格与点（Windows 不允许以点/空格结尾）
    let trimmed = out.trim().trim_matches(|c| c == '.' || c == ' ').trim();
    let mut result: String = trimmed.chars().take(60).collect();
    if result.is_empty() {
        result = FALLBACK_GAME.to_string();
    }
    result
}

/// 成就截图根目录；取不到图片目录时退回 `%APPDATA%\PC Game Master\成就截图`
pub fn root_dir() -> PathBuf {
    let base = pictures_dir()
        .or_else(|| std::env::var_os("USERPROFILE").map(|p| PathBuf::from(p).join("Pictures")))
        .unwrap_or_else(|| {
            std::env::var_os("APPDATA")
                .map(PathBuf::from)
                .unwrap_or_else(std::env::temp_dir)
                .join("PC Game Master")
                .join("Pictures")
        });
    base.join(ROOT_PARENT).join(ROOT_NAME)
}

/// 某款游戏的专属截图目录（不自动创建，调用方按需 create_dir_all）
pub fn game_dir(game_name: &str) -> PathBuf {
    let name = if game_name.trim().is_empty() {
        FALLBACK_GAME.to_string()
    } else {
        sanitize_name(game_name)
    };
    root_dir().join(name)
}

/// 生成不重复的截图完整路径（目录会自动创建）
pub fn next_shot_path(dir: &Path, title: &str) -> PathBuf {
    let _ = std::fs::create_dir_all(dir);
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
    let title = sanitize_name(title);
    let base = format!("{}_{}", stamp, title);
    let mut p = dir.join(format!("{}.png", base));
    let mut n = 2u32;
    while p.exists() && n < 1000 {
        p = dir.join(format!("{}_{}.png", base, n));
        n += 1;
    }
    p
}

/// 把 RGBA8 像素保存为 PNG
pub fn save_png(path: &Path, w: u32, h: u32, rgba: &[u8]) -> bool {
    if w == 0 || h == 0 || rgba.len() < (w as usize) * (h as usize) * 4 {
        return false;
    }
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    image::save_buffer(path, rgba, w, h, image::ColorType::Rgba8).is_ok()
}

#[cfg(windows)]
fn pictures_dir() -> Option<PathBuf> {
    use windows_sys::Win32::System::Com::CoTaskMemFree;
    use windows_sys::Win32::UI::Shell::{SHGetKnownFolderPath, FOLDERID_Pictures};
    unsafe {
        let mut path: *mut u16 = std::ptr::null_mut();
        let hr = SHGetKnownFolderPath(
            &FOLDERID_Pictures,
            0,
            std::ptr::null_mut(),
            &mut path,
        );
        if hr < 0 || path.is_null() {
            return None;
        }
        let mut len = 0usize;
        while *path.add(len) != 0 {
            len += 1;
        }
        let s = String::from_utf16_lossy(std::slice::from_raw_parts(path, len));
        CoTaskMemFree(path as *const std::ffi::c_void);
        if s.is_empty() {
            None
        } else {
            Some(PathBuf::from(s))
        }
    }
}

#[cfg(not(windows))]
fn pictures_dir() -> Option<PathBuf> {
    None
}

/// 抓取虚拟屏幕区域 (left, top, w, h) 的像素，返回 RGBA8（不透明）
#[cfg(windows)]
pub fn capture_rect(left: i32, top: i32, w: i32, h: i32) -> Option<Vec<u8>> {
    use windows_sys::Win32::Graphics::Gdi::{
        BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, ReleaseDC,
        SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, SRCCOPY,
    };
    if w <= 0 || h <= 0 || w > 16384 || h > 16384 {
        return None;
    }
    unsafe {
        let screen = GetDC(std::ptr::null_mut());
        if screen.is_null() {
            return None;
        }
        let mem = CreateCompatibleDC(screen);
        if mem.is_null() {
            ReleaseDC(std::ptr::null_mut(), screen);
            return None;
        }
        let mut bmi: BITMAPINFO = std::mem::zeroed();
        bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bmi.bmiHeader.biWidth = w;
        bmi.bmiHeader.biHeight = -h; // 自上而下
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        bmi.bmiHeader.biCompression = BI_RGB;
        let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
        let bmp = CreateDIBSection(screen, &bmi, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
        if bmp.is_null() || bits.is_null() {
            DeleteDC(mem);
            ReleaseDC(std::ptr::null_mut(), screen);
            return None;
        }
        let old = SelectObject(mem, bmp as _);
        let ok = BitBlt(mem, 0, 0, w, h, screen, left, top, SRCCOPY) != 0;
        SelectObject(mem, old);
        let out = if ok {
            let src = std::slice::from_raw_parts(bits as *const u8, (w as usize) * (h as usize) * 4);
            let mut rgba = vec![0u8; src.len()];
            for i in 0..(w as usize * h as usize) {
                let s = i * 4;
                rgba[s] = src[s + 2];
                rgba[s + 1] = src[s + 1];
                rgba[s + 2] = src[s];
                rgba[s + 3] = 255;
            }
            Some(rgba)
        } else {
            None
        };
        DeleteObject(bmp as _);
        DeleteDC(mem);
        ReleaseDC(std::ptr::null_mut(), screen);
        out
    }
}

#[cfg(not(windows))]
pub fn capture_rect(_left: i32, _top: i32, _w: i32, _h: i32) -> Option<Vec<u8>> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_names_for_windows_paths() {
        assert_eq!(sanitize_name("Chained Echoes"), "Chained Echoes");
        assert_eq!(sanitize_name("A/B:C*D?\"E<F>G|H"), "A B C D E F G H");
        assert_eq!(sanitize_name("   "), FALLBACK_GAME);
        assert_eq!(sanitize_name("...name..."), "name");
        // 连续空格合并
        assert_eq!(sanitize_name("a    b"), "a b");
        // 过长截断
        assert!(sanitize_name(&"长".repeat(200)).chars().count() <= 60);
        // 中文与常见符号保留
        assert_eq!(sanitize_name("声名远扬（稀有）"), "声名远扬（稀有）");
    }

    #[test]
    fn builds_per_game_dirs() {
        let root = root_dir();
        assert!(root.ends_with(Path::new("PC Game Master").join("成就截图")));
        let d = game_dir("Hades");
        assert!(d.ends_with("Hades"));
        assert!(game_dir("").ends_with(FALLBACK_GAME));
    }

    #[test]
    fn saves_png_to_temp_dir() {
        let dir = std::env::temp_dir().join("pcgm_shots_test");
        let _ = std::fs::remove_dir_all(&dir);
        let path = next_shot_path(&dir, "测试成就");
        assert!(path.exists() == false);
        let px = vec![255u8; 4 * 4 * 4];
        assert!(save_png(&path, 4, 4, &px));
        assert!(path.exists());
        let img = image::open(&path).unwrap().to_rgba8();
        assert_eq!(img.dimensions(), (4, 4));
        // 同名再取一次会自动追加序号
        let path2 = next_shot_path(&dir, "测试成就");
        assert_ne!(path, path2);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

