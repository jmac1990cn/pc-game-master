//! Windows 注册表读取辅助（对应原 src/registry.js）。
//!
//! 原版通过子进程 `reg query` 解析文本输出（还要手工按 GBK 解码），
//! 这里直接用 winreg 调 Win32 注册表 API：不再起子进程，没有代码页乱码，
//! 卸载表几百个子键的读取也是进程内完成。

#![allow(dead_code)]

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegRoot {
    Hkcu,
    Hklm,
    Hkcr,
    Hku,
    Hkcc,
}

/// 拆分 `HKCU\Software\Valve\Steam` 这类根键缩写路径
pub fn split_key(path: &str) -> Option<(RegRoot, String)> {
    let normalized = path.trim().replace('/', "\\");
    let normalized = normalized.trim_end_matches('\\');
    let (head, rest) = match normalized.find('\\') {
        Some(i) => (&normalized[..i], &normalized[i + 1..]),
        None => (normalized, ""),
    };
    let root = match head.to_ascii_uppercase().as_str() {
        "HKCU" | "HKEY_CURRENT_USER" => RegRoot::Hkcu,
        "HKLM" | "HKEY_LOCAL_MACHINE" => RegRoot::Hklm,
        "HKCR" | "HKEY_CLASSES_ROOT" => RegRoot::Hkcr,
        "HKU" | "HKEY_USERS" => RegRoot::Hku,
        "HKCC" | "HKEY_CURRENT_CONFIG" => RegRoot::Hkcc,
        _ => return None,
    };
    Some((root, rest.to_string()))
}

/// 读取某个键下的单个字符串值，不存在 / 打不开返回 None
pub fn read_value(_key_path: &str, _value_name: &str) -> Option<String> {
    imp::read_value(_key_path, _value_name)
}

/// 枚举某个键下的直接子键名
pub fn list_subkeys(_key_path: &str) -> Vec<String> {
    imp::list_subkeys(_key_path)
}

/// 写入 HKCU 下的字符串值（键不存在会自动创建）
pub fn set_hkcu_string(_key_path: &str, _value_name: &str, _data: &str) -> Result<(), String> {
    imp::set_hkcu_string(_key_path, _value_name, _data)
}

/// 删除 HKCU 下的某个值（原值不存在返回 false）
pub fn delete_hkcu_value(_key_path: &str, _value_name: &str) -> bool {
    imp::delete_hkcu_value(_key_path, _value_name)
}

/// 枚举某个键下每个直接子键的指定值：返回 (子键名, 值)。
/// 对应原版 `queryRegValuesRecursive(root, 'DisplayName')` 的用途，
/// 但用 API 直接枚举，不需要子进程。
pub fn subkeys_with_value(_key_path: &str, _value_name: &str) -> Vec<(String, String)> {
    imp::subkeys_with_value(_key_path, _value_name)
}

/* ----------------------------- 路径工具（纯函数） ----------------------------- */

/// 将注册表里可能带图标索引的 DisplayIcon 解析为干净 exe 路径：
/// `"C:\x\y.exe,0"` → `C:\x\y.exe`；不是 .exe 时返回 None
pub fn clean_exe_from_icon(icon: &str) -> Option<String> {
    if icon.is_empty() {
        return None;
    }
    let mut p = icon.trim().to_string();
    if p.len() >= 2 && p.starts_with('"') && p.ends_with('"') {
        p = p[1..p.len() - 1].to_string();
    }
    // 去掉 ",0" 或 ",-123" 这类图标索引后缀
    if let Some(comma) = p.rfind(',') {
        let tail = p[comma + 1..].trim();
        let digits = tail.strip_prefix('-').unwrap_or(tail);
        if comma > 0 && !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()) {
            p = p[..comma].to_string();
        }
    }
    let p = p.trim_matches('"').trim().to_string();
    if p.to_lowercase().ends_with(".exe") {
        Some(normalize_win_path(&p))
    } else {
        None
    }
}

/// 轻量 Windows 路径规范化：统一反斜杠、合并重复分隔符（保留 UNC 前缀）
pub fn normalize_win_path(p: &str) -> String {
    let replaced = p.replace('/', "\\");
    let unc = replaced.starts_with("\\\\");
    let body = if unc { &replaced[2..] } else { &replaced[..] };
    let mut out = String::with_capacity(replaced.len());
    if unc {
        out.push_str("\\\\");
    }
    let mut prev_sep = false;
    for ch in body.chars() {
        if ch == '\\' {
            if prev_sep {
                continue;
            }
            prev_sep = true;
        } else {
            prev_sep = false;
        }
        out.push(ch);
    }
    out
}

/* ----------------------------- Windows 实现 ----------------------------- */

#[cfg(windows)]
mod imp {
    use super::{split_key, RegRoot};
    use winreg::enums::{
        HKEY_CLASSES_ROOT, HKEY_CURRENT_CONFIG, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE,
        HKEY_USERS, KEY_READ, KEY_SET_VALUE, REG_DWORD, REG_EXPAND_SZ, REG_MULTI_SZ, REG_QWORD,
        REG_SZ,
    };
    use winreg::{RegKey, HKEY};

    fn predef(root: RegRoot) -> HKEY {
        match root {
            RegRoot::Hkcu => HKEY_CURRENT_USER,
            RegRoot::Hklm => HKEY_LOCAL_MACHINE,
            RegRoot::Hkcr => HKEY_CLASSES_ROOT,
            RegRoot::Hku => HKEY_USERS,
            RegRoot::Hkcc => HKEY_CURRENT_CONFIG,
        }
    }

    fn open(path: &str) -> Option<RegKey> {
        let (root, sub) = split_key(path)?;
        let base = RegKey::predef(predef(root));
        if sub.is_empty() {
            Some(base)
        } else {
            base.open_subkey_with_flags(&sub, KEY_READ).ok()
        }
    }

    fn raw_to_string(value: &winreg::RegValue) -> Option<String> {
        if value.vtype == REG_SZ || value.vtype == REG_EXPAND_SZ {
            let mut units: Vec<u16> = value
                .bytes
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect();
            while units.last() == Some(&0) {
                units.pop();
            }
            Some(String::from_utf16_lossy(&units))
        } else if value.vtype == REG_MULTI_SZ {
            let units: Vec<u16> = value
                .bytes
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect();
            let stop = units.iter().position(|&u| u == 0).unwrap_or(units.len());
            Some(String::from_utf16_lossy(&units[..stop]))
        } else if value.vtype == REG_DWORD {
            if value.bytes.len() >= 4 {
                Some(u32::from_le_bytes([value.bytes[0], value.bytes[1], value.bytes[2], value.bytes[3]]).to_string())
            } else {
                None
            }
        } else if value.vtype == REG_QWORD {
            if value.bytes.len() >= 8 {
                let mut b = [0u8; 8];
                b.copy_from_slice(&value.bytes[..8]);
                Some(u64::from_le_bytes(b).to_string())
            } else {
                None
            }
        } else {
            None
        }
    }

    pub fn read_value(key_path: &str, value_name: &str) -> Option<String> {
        let key = open(key_path)?;
        let raw = key.get_raw_value(value_name).ok()?;
        raw_to_string(&raw)
    }

    pub fn list_subkeys(key_path: &str) -> Vec<String> {
        let Some(key) = open(key_path) else {
            return Vec::new();
        };
        key.enum_keys().filter_map(|k| k.ok()).collect()
    }

    pub fn set_hkcu_string(key_path: &str, value_name: &str, data: &str) -> Result<(), String> {
        let sub = key_path.trim_start_matches("HKCU\\").trim_start_matches("HKEY_CURRENT_USER\\");
        let sub = sub.trim_matches('\\');
        let (key, _) = RegKey::predef(HKEY_CURRENT_USER)
            .create_subkey(sub)
            .map_err(|e| format!("打开注册表键失败：{}", e))?;
        key.set_value(value_name, &data.to_string())
            .map_err(|e| format!("写入注册表值失败：{}", e))
    }

    pub fn delete_hkcu_value(key_path: &str, value_name: &str) -> bool {
        let sub = key_path.trim_start_matches("HKCU\\").trim_start_matches("HKEY_CURRENT_USER\\");
        let sub = sub.trim_matches('\\');
        match RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags(sub, KEY_SET_VALUE) {
            Ok(key) => key.delete_value(value_name).is_ok(),
            Err(_) => false,
        }
    }

    pub fn subkeys_with_value(key_path: &str, value_name: &str) -> Vec<(String, String)> {
        let Some(key) = open(key_path) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for sub in key.enum_keys().flatten() {
            if let Ok(sub_key) = key.open_subkey_with_flags(&sub, KEY_READ) {
                if let Ok(raw) = sub_key.get_raw_value(value_name) {
                    if let Some(s) = raw_to_string(&raw) {
                        out.push((sub.clone(), s));
                    }
                }
            }
        }
        out
    }
}

/* ----------------------------- 非 Windows 桩 ----------------------------- */

#[cfg(not(windows))]
mod imp {
    pub fn read_value(_key_path: &str, _value_name: &str) -> Option<String> {
        None
    }
    pub fn list_subkeys(_key_path: &str) -> Vec<String> {
        Vec::new()
    }
    pub fn subkeys_with_value(_key_path: &str, _value_name: &str) -> Vec<(String, String)> {
        Vec::new()
    }
    pub fn set_hkcu_string(_key_path: &str, _value_name: &str, _data: &str) -> Result<(), String> {
        Err("unsupported-platform".into())
    }
    pub fn delete_hkcu_value(_key_path: &str, _value_name: &str) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_keys() {
        let (root, sub) = split_key("HKCU\\Software\\Valve\\Steam").unwrap();
        assert_eq!(root, RegRoot::Hkcu);
        assert_eq!(sub, "Software\\Valve\\Steam");
        let (root, sub) = split_key("HKLM/Software/X/").unwrap();
        assert_eq!(root, RegRoot::Hklm);
        assert_eq!(sub, "Software\\X");
        assert!(split_key("not-a-key").is_none());
    }

    #[test]
    fn clean_icon() {
        assert_eq!(
            clean_exe_from_icon("\"C:\\Games\\a.exe\",0").as_deref(),
            Some("C:\\Games\\a.exe")
        );
        assert_eq!(
            clean_exe_from_icon("D:\\Games\\b.exe,-101").as_deref(),
            Some("D:\\Games\\b.exe")
        );
        assert_eq!(
            clean_exe_from_icon("D:/Games//c.exe").as_deref(),
            Some("D:\\Games\\c.exe")
        );
        assert_eq!(clean_exe_from_icon("C:\\Games\\d.dll").as_deref(), None);
        assert_eq!(clean_exe_from_icon(""), None);
    }
}
