//! 开机自启（对应原 main.js 的 applyLoginItem）。
//!
//! 管家以普通权限运行、用户级安装，登录时静默拉起用 HKCU\...\Run 即可（不弹 UAC）：
//!   - openAtLogin=true 写入 `"<当前 exe>"`；false 删除该值
//!   - 不再调用 schtasks 清理旧版任务计划（避免每次启动都起子进程/受安全策略拦截）

const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const VALUE_NAME: &str = "PC Game Master";

/// 应用开机自启设置（启动时与设置保存时调用）
pub fn apply_login_item(open: bool) {
    if open {
        match std::env::current_exe() {
            Ok(exe) => {
                let quoted = format!("\"{}\"", exe.to_string_lossy());
                if let Err(e) = crate::registry::set_hkcu_string(RUN_KEY, VALUE_NAME, &quoted) {
                    crate::log::log("settings", &format!("写入开机自启失败：{}", e));
                }
            }
            Err(e) => crate::log::log("settings", &format!("获取程序路径失败：{}", e)),
        }
    } else {
        let _ = crate::registry::delete_hkcu_value(RUN_KEY, VALUE_NAME);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn registry_roundtrip_under_test_key() {
        // 不触碰真实 Run 键，用独立的测试键验证写入/删除辅助
        let key = "Software\\PCGameMasterTest";
        let name = "AutoStartProbe";
        crate::registry::set_hkcu_string(key, name, "\"C:\\x\\a.exe\"").unwrap();
        assert_eq!(
            crate::registry::read_value("HKCU\\Software\\PCGameMasterTest", name).as_deref(),
            Some("\"C:\\x\\a.exe\"")
        );
        assert!(crate::registry::delete_hkcu_value(key, name));
        assert!(crate::registry::read_value("HKCU\\Software\\PCGameMasterTest", name).is_none());
    }
}
