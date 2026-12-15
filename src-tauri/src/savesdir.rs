//! 存档目录探测（移植自原 src/savedir.js）：一键直达游戏存档位置。
//!
//! Windows 上游戏存档散落在很多地方，这里按「命中概率」依次探测：
//!   1. 用户手动指定的存档目录（最高优先级）
//!   2. Steam 云存档目录   <Steam>\userdata\<账号ID>\<appid>\（含 remote 子目录）
//!   3. 我的文档            Documents\<游戏名>、Documents\My Games\<游戏名>
//!   4. 保存的游戏          Saved Games\<游戏名>
//!   5. AppData             AppData\Roaming\<游戏名>、AppData\Local\<游戏名>、AppData\LocalLow\<游戏名>
//!   6. 安装目录下          <安装目录>\save|saves|SaveData|SaveGames 等
//!
//! 只返回「实际存在」的目录（自定义目录除外，即使暂不存在也回显，便于用户确认）。

use crate::games::vstr;
use serde::Serialize;
use serde_json::Value;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

/* ----------------------------- 工具 ----------------------------- */

fn exists(p: &str) -> bool {
    !p.is_empty() && std::fs::metadata(p).map(|m| m.is_dir()).unwrap_or(false)
}

/// 目录浅层信息：条目数 + 最近修改时间（毫秒，用于界面上区分哪个才是真存档）
fn describe(dir: &str) -> (usize, Option<i64>) {
    let mut entries = 0usize;
    let mut last = 0i64;
    if let Ok(rd) = std::fs::read_dir(dir) {
        let list: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
        entries = list.len();
        for p in list.into_iter().take(40) {
            if let Ok(md) = std::fs::metadata(&p) {
                if let Ok(mtime) = md.modified() {
                    if let Ok(d) = mtime.duration_since(UNIX_EPOCH) {
                        let ms = d.as_millis() as i64;
                        if ms > last {
                            last = ms;
                        }
                    }
                }
            }
        }
    }
    (entries, if last > 0 { Some(last) } else { None })
}

/// 路径最后一段（同时接受 `/` 与 `\`，忽略末尾分隔符）
fn basename(p: &str) -> String {
    let trimmed = p.trim_end_matches(['/', '\\']);
    trimmed.rsplit(['/', '\\']).next().unwrap_or("").to_string()
}

/// 去掉末尾的 `.exe`（忽略大小写）
fn strip_exe(name: &str) -> String {
    let bytes = name.as_bytes();
    if bytes.len() >= 4 && bytes[bytes.len() - 4..].eq_ignore_ascii_case(b".exe") {
        name[..name.len() - 4].to_string()
    } else {
        name.to_string()
    }
}

/// 游戏名的各种写法：中文名 / 英文名 / 安装目录名 / exe 名，并做常见变形
pub fn name_variants(game: &Value) -> Vec<String> {
    let mut raw: Vec<String> = Vec::new();
    let name = vstr(game, "name");
    if !name.is_empty() {
        raw.push(name);
    }
    let name_en = vstr(game, "nameEn");
    if !name_en.is_empty() {
        raw.push(name_en);
    }
    let install_path = vstr(game, "installPath");
    if !install_path.is_empty() {
        raw.push(basename(&install_path));
    }
    let executable = vstr(game, "executable");
    if !executable.is_empty() {
        raw.push(strip_exe(&basename(&executable)));
    }

    let mut seen: HashSet<String> = HashSet::new();
    let mut out: Vec<String> = Vec::new();
    let mut add = |s: &str| {
        if !s.is_empty() && seen.insert(s.to_string()) {
            out.push(s.to_string());
        }
    };
    for n in raw {
        let s = n.trim();
        if s.is_empty() {
            continue;
        }
        add(s);
        // 去掉 Windows 文件名非法字符（"只狼：影逝二度" → "只狼影逝二度"）
        let clean: String = s
            .chars()
            .filter(|c| !matches!(c, ':' | '：' | '\\' | '/' | '*' | '?' | '"' | '<' | '>' | '|'))
            .collect();
        let clean = clean.trim();
        if !clean.is_empty() && clean != s {
            add(clean);
        }
        // 去掉副标题（"只狼：影逝二度" → "只狼"、"A - B" → "A"）；两字短名也要保留
        let head = s.split(|c| matches!(c, ':' | '：' | '-' | '–' | '—')).next().unwrap_or("").trim();
        if head.chars().count() >= 2 && head != s {
            add(head);
        }
        // 去掉空格与下划线（"My Game" → "MyGame" / "My_Game"）
        let nospace: String = s.chars().filter(|c| !c.is_whitespace()).collect();
        if !nospace.is_empty() && nospace != s {
            add(&nospace);
        }
        // JS: s.replace(/\s+/g, '_') —— 连续空白折叠成一个下划线
        let mut underscore = String::with_capacity(s.len() + 2);
        let mut in_ws = false;
        for ch in s.chars() {
            if ch.is_whitespace() {
                if !in_ws {
                    underscore.push('_');
                    in_ws = true;
                }
            } else {
                in_ws = false;
                underscore.push(ch);
            }
        }
        if !underscore.is_empty() && underscore != s {
            add(&underscore);
        }
    }
    out.retain(|s| s.chars().count() >= 2);
    out.truncate(24);
    out
}

/* ----------------------------- 各来源 ----------------------------- */

/// 当前用户的常见存档根目录（可注入，便于单测不依赖真实用户目录）
#[derive(Debug, Clone, Default)]
pub struct SaveEnv {
    pub user_profile: String,
    pub appdata: String,
    pub local_appdata: String,
}

impl SaveEnv {
    pub fn from_system() -> Self {
        let get = |k: &str| std::env::var(k).ok().filter(|s| !s.is_empty()).unwrap_or_default();
        let home = get("USERPROFILE");
        let mut appdata = get("APPDATA");
        if appdata.is_empty() && !home.is_empty() {
            appdata = join_str(&home, &["AppData", "Roaming"]);
        }
        let mut local_appdata = get("LOCALAPPDATA");
        if local_appdata.is_empty() && !home.is_empty() {
            local_appdata = join_str(&home, &["AppData", "Local"]);
        }
        SaveEnv {
            user_profile: home,
            appdata,
            local_appdata,
        }
    }
}

fn join_str(base: &str, parts: &[&str]) -> String {
    let mut p = PathBuf::from(base);
    for part in parts {
        p.push(part);
    }
    p.to_string_lossy().to_string()
}

/// 全部账号的 Steam userdata 根目录（`<Steam>\userdata\<数字账号>`）
fn steam_userdata_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    let Some(steam_path) = crate::registry::read_value("HKCU\\Software\\Valve\\Steam", "SteamPath") else {
        return roots;
    };
    if steam_path.trim().is_empty() {
        return roots;
    }
    let ud = Path::new(&steam_path).join("userdata");
    let Ok(rd) = std::fs::read_dir(&ud) else {
        return roots;
    };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        let numeric = !name.is_empty() && name.chars().all(|c| c.is_ascii_digit());
        if numeric && e.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            roots.push(e.path());
        }
    }
    roots
}

/// 一条候选存档目录（序列化给前端：path / source / exists / entries / lastModified）
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveDirInfo {
    pub path: String,
    pub source: String,
    pub exists: bool,
    pub entries: usize,
    pub last_modified: Option<i64>,
}

fn source_weight(source: &str) -> i32 {
    match source {
        "自定义" => 0,
        "Steam 云存档" => 1,
        "保存的游戏" => 2,
        "我的文档" => 3,
        "AppData" => 4,
        "LocalLow" => 5,
        "安装目录" => 6,
        _ => 9,
    }
}

/// 探测某款游戏的候选存档目录（可注入用户目录与 Steam 账号根，便于单测）。
pub fn find_save_dirs_with(game: &Value, env: &SaveEnv, steam_roots: &[PathBuf]) -> Vec<SaveDirInfo> {
    let mut out: Vec<SaveDirInfo> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut push = |p: &str, source: &str, force: bool| {
        if p.is_empty() {
            return;
        }
        let norm = crate::registry::normalize_win_path(p);
        let key = norm.to_lowercase();
        if seen.contains(&key) {
            return;
        }
        let ok = exists(&norm);
        if !ok && !force {
            return;
        }
        seen.insert(key);
        let (entries, last_modified) = if ok { describe(&norm) } else { (0, None) };
        out.push(SaveDirInfo {
            path: norm,
            source: source.to_string(),
            exists: ok,
            entries,
            last_modified,
        });
    };

    // 1) 用户自定义（即使暂不存在也回显）
    let save_dir = vstr(game, "saveDir");
    if !save_dir.is_empty() {
        push(&save_dir, "自定义", true);
    }

    let variants = name_variants(game);

    // 2) Steam 云存档（仅 Steam 平台按 appid 探测；其它平台填的 appid 只补资料）
    let appid = vstr(game, "appid");
    if vstr(game, "platform") == "steam" && !appid.is_empty() {
        for root in steam_roots {
            let base = root.join(&appid);
            push(&base.to_string_lossy(), "Steam 云存档", false);
            push(&base.join("remote").to_string_lossy(), "Steam 云存档", false);
        }
    }

    // 3~5) 用户目录下的常见位置
    let home = env.user_profile.as_str();
    let local_low = if !home.is_empty() {
        join_str(home, &["AppData", "LocalLow"])
    } else {
        String::new()
    };

    let mut bases: Vec<(String, &str)> = Vec::new();
    if !home.is_empty() {
        bases.push((join_str(home, &["Saved Games"]), "保存的游戏"));
        bases.push((join_str(home, &["Documents", "My Games"]), "我的文档"));
        bases.push((join_str(home, &["Documents"]), "我的文档"));
    }
    if !env.appdata.is_empty() {
        bases.push((env.appdata.clone(), "AppData"));
    }
    if !env.local_appdata.is_empty() {
        bases.push((env.local_appdata.clone(), "AppData"));
    }
    if !local_low.is_empty() {
        bases.push((local_low, "LocalLow"));
    }

    for (base, source) in &bases {
        if !exists(base) {
            continue;
        }
        for v in &variants {
            push(&join_str(base, &[v.as_str()]), source, false);
        }
    }

    // 6) 安装目录下的常见存档子目录
    let install_path = vstr(game, "installPath");
    if !install_path.is_empty() && exists(&install_path) {
        for sub in ["save", "saves", "SaveData", "SaveGames", "savegame", "SaveData", "saved", "Saved Games", "Profile", "profiles"] {
            push(&join_str(&install_path, &[sub]), "安装目录", false);
        }
        for v in variants.iter().take(6) {
            push(&join_str(&install_path, &[v.as_str()]), "安装目录", false);
        }
    }

    // 排序：自定义 > Steam 云存档 > 其他；同类按最近修改时间倒序
    out.sort_by(|a, b| {
        let wa = source_weight(&a.source);
        let wb = source_weight(&b.source);
        if wa != wb {
            wa.cmp(&wb)
        } else {
            b.last_modified.unwrap_or(0).cmp(&a.last_modified.unwrap_or(0))
        }
    });

    out.truncate(12);
    out
}

/// 探测某款游戏的候选存档目录（使用真实系统环境与 Steam 目录）。
/// `game` 为已合并配置的游戏对象（name/nameEn/installPath/executable/appid/platform/saveDir）。
pub fn find_save_dirs(game: &Value) -> Vec<SaveDirInfo> {
    let env = SaveEnv::from_system();
    let roots = if vstr(game, "platform") == "steam" && !vstr(game, "appid").is_empty() {
        steam_userdata_roots()
    } else {
        Vec::new()
    };
    find_save_dirs_with(game, &env, &roots)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::time::SystemTime;

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let p = std::env::temp_dir().join(format!("pcm-save-{}-{}-{}", tag, std::process::id(), nanos));
            std::fs::create_dir_all(&p).unwrap();
            TempDir(p)
        }
        fn path(&self) -> &Path {
            &self.0
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn s(p: &Path) -> String {
        p.to_string_lossy().to_string()
    }

    #[test]
    fn name_variants_covers_colon_subtitle_spaces_and_executable() {
        let g = json!({
            "name": "只狼：影逝二度",
            "nameEn": "Sekiro: Shadows Die Twice",
            "installPath": "D:\\Games\\Sekiro",
            "executable": "D:\\Games\\Sekiro\\sekiro.exe"
        });
        let v = name_variants(&g);
        // 原名 / 去非法字符 / 去副标题 / 英文名
        assert!(v.contains(&"只狼：影逝二度".to_string()));
        assert!(v.contains(&"只狼影逝二度".to_string()));
        assert!(v.contains(&"只狼".to_string()));
        assert!(v.contains(&"Sekiro: Shadows Die Twice".to_string()));
        assert!(v.contains(&"Sekiro".to_string()));
        // 去空格 / 空格换下划线只动空白，冒号保留（与原版一致）
        assert!(v.contains(&"Sekiro:ShadowsDieTwice".to_string()));
        assert!(v.contains(&"Sekiro:_Shadows_Die_Twice".to_string()));
        // 安装目录名 / exe 名（去掉 .exe）
        assert!(v.contains(&"Sekiro".to_string()));
        assert!(v.contains(&"sekiro".to_string()));
        // 两字短名保留；过短（<2 字符）被过滤
        assert!(v.iter().all(|x| x.chars().count() >= 2));

        let short = json!({ "name": "A - B" });
        let vs = name_variants(&short);
        assert!(!vs.contains(&"A".to_string()), "单字符副标题头不应保留: {:?}", vs);

        let spaced = json!({ "name": "My  Game" });
        let vv = name_variants(&spaced);
        assert!(vv.contains(&"MyGame".to_string()));
        assert!(vv.contains(&"My_Game".to_string()));

        // 去重且保持顺序，最多 24 个
        let empty = json!({});
        assert!(name_variants(&empty).is_empty());
    }

    #[test]
    fn describe_counts_entries_and_last_modified() {
        let root = TempDir::new("describe");
        let dir = root.path().join("save");
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("a.sav"), b"x").unwrap();
        std::fs::write(dir.join("b.sav"), b"y").unwrap();
        let (entries, last) = describe(&s(&dir));
        assert_eq!(entries, 3);
        assert!(last.unwrap_or(0) > 1_000_000_000_000, "mtime 应为合理的毫秒时间戳");
        let (entries, last) = describe(&s(&root.path().join("missing")));
        assert_eq!(entries, 0);
        assert!(last.is_none());
    }

    #[test]
    fn custom_dir_is_kept_even_if_missing_and_comes_first() {
        let root = TempDir::new("custom");
        let missing = root.path().join("not-created-yet");
        let g = json!({ "name": "Some Game", "saveDir": s(&missing) });
        let env = SaveEnv {
            user_profile: s(root.path()),
            appdata: String::new(),
            local_appdata: String::new(),
        };
        let dirs = find_save_dirs_with(&g, &env, &[]);
        assert_eq!(dirs.len(), 1);
        assert_eq!(dirs[0].source, "自定义");
        assert!(!dirs[0].exists);
        assert_eq!(dirs[0].entries, 0);
        assert!(dirs[0].last_modified.is_none());
        assert_eq!(dirs[0].path, crate::registry::normalize_win_path(&s(&missing)));
    }

    #[test]
    fn finds_dirs_across_sources_in_priority_order_and_dedups() {
        let root = TempDir::new("sources");
        let home = root.path().join("home");
        let docs = home.join("Documents");
        let saved = home.join("Saved Games");
        let roaming = home.join("AppData").join("Roaming");
        let local = home.join("AppData").join("Local");
        let locallow = home.join("AppData").join("LocalLow");
        let install = home.join("Games").join("My Game");
        for d in [
            docs.join("My Game"),
            docs.join("My Games").join("MyGame"),
            saved.join("MyGame"),
            roaming.join("MyGame"),
            local.join("MyGame"),
            locallow.join("MyGame"),
            install.join("save"),
            install.join("SaveGames"),
        ] {
            std::fs::create_dir_all(&d).unwrap();
        }
        std::fs::write(docs.join("My Game").join("slot1.sav"), b"1").unwrap();

        let g = json!({
            "name": "My Game",
            "nameEn": "My Game",
            "installPath": s(&install),
            "platform": "manual"
        });
        let env = SaveEnv {
            user_profile: s(&home),
            appdata: s(&roaming),
            local_appdata: s(&local),
        };
        let dirs = find_save_dirs_with(&g, &env, &[]);

        // 各来源命中且顺序按权重不下降
        let weights: Vec<i32> = dirs.iter().map(|d| source_weight(&d.source)).collect();
        assert!(weights.windows(2).all(|w| w[0] <= w[1]), "来源顺序应按权重: {:?}", dirs.iter().map(|d| &d.source).collect::<Vec<_>>());
        assert!(dirs.iter().any(|d| d.source == "保存的游戏" && d.path.ends_with("Saved Games\\MyGame")), "{:?}", dirs);
        assert!(dirs.iter().any(|d| d.source == "我的文档" && d.path.ends_with("Documents\\My Game")));
        assert!(dirs.iter().any(|d| d.source == "我的文档" && d.path.ends_with("Documents\\My Games\\MyGame")));
        assert!(dirs.iter().any(|d| d.source == "AppData" && d.path.ends_with("Roaming\\MyGame")));
        assert!(dirs.iter().any(|d| d.source == "AppData" && d.path.ends_with("Local\\MyGame")));
        assert!(dirs.iter().any(|d| d.source == "LocalLow" && d.path.ends_with("LocalLow\\MyGame")));
        assert!(dirs.iter().any(|d| d.source == "安装目录" && d.path.ends_with("My Game\\save")));
        assert!(dirs.iter().any(|d| d.source == "安装目录" && d.path.ends_with("My Game\\SaveGames")));
        // 存在的目录都带条目数与修改时间
        let hit = dirs.iter().find(|d| d.path.ends_with("Documents\\My Game")).unwrap();
        assert!(hit.exists);
        assert_eq!(hit.entries, 1);
        assert!(hit.last_modified.is_some());

        // 自定义路径与自动探测指向同一目录（大小写 / 斜杠不同）→ 只保留自定义一条
        let same = s(&docs.join("My Game")).replace('\\', "/");
        let g2 = json!({ "name": "My Game", "installPath": s(&install), "saveDir": same });
        let dirs2 = find_save_dirs_with(&g2, &env, &[]);
        let same_count = dirs2.iter().filter(|d| d.path.to_lowercase().ends_with("documents\\my game")).count();
        assert_eq!(same_count, 1, "同目录应去重: {:?}", dirs2);
        let first = &dirs2[0];
        assert_eq!(first.source, "自定义");
        assert!(first.exists);
        // 返回上限 12 条
        assert!(dirs2.len() <= 12);
    }

    #[test]
    fn steam_cloud_dirs_only_for_steam_platform_with_appid() {
        let root = TempDir::new("steam");
        let acc1 = root.path().join("userdata").join("111");
        let acc2 = root.path().join("userdata").join("222");
        std::fs::create_dir_all(acc1.join("570").join("remote")).unwrap();
        std::fs::create_dir_all(acc2.join("570")).unwrap();
        let roots = vec![acc1.clone(), acc2.clone()];
        let env = SaveEnv::default();

        let g = json!({ "name": "Dota 2", "platform": "steam", "appid": "570" });
        let dirs = find_save_dirs_with(&g, &env, &roots);
        assert_eq!(dirs.len(), 3, "{:?}", dirs);
        assert!(dirs.iter().all(|d| d.source == "Steam 云存档" && d.exists));
        assert!(dirs.iter().any(|d| d.path.ends_with("111\\570")));
        assert!(dirs.iter().any(|d| d.path.ends_with("111\\570\\remote")));
        assert!(dirs.iter().any(|d| d.path.ends_with("222\\570")));
        // 不存在的 remote 不返回
        assert!(!dirs.iter().any(|d| d.path.ends_with("222\\570\\remote")));

        // 非 Steam 平台即使填了 appid 也不查 Steam 云存档（appid 只补资料）
        let epic = json!({ "name": "Dota 2", "platform": "epic", "appid": "570" });
        assert!(find_save_dirs_with(&epic, &env, &roots).is_empty());
        // Steam 平台没有 appid 也不查
        let no_id = json!({ "name": "Dota 2", "platform": "steam" });
        assert!(find_save_dirs_with(&no_id, &env, &roots).is_empty());
    }

    #[test]
    #[ignore = "真机诊断：打印本机几款游戏的候选存档目录（只读）"]
    fn real_machine_save_dirs() {
        let games = [
            json!({ "name": "Dota 2", "nameEn": "Dota 2", "platform": "steam", "appid": "570" }),
            json!({ "name": "Counter-Strike 2", "nameEn": "Counter-Strike 2", "platform": "steam", "appid": "730" }),
        ];
        for g in games {
            let dirs = find_save_dirs(&g);
            println!("{} -> {} 个候选", vstr(&g, "name"), dirs.len());
            for d in dirs {
                println!("  [{}] {} exists={} entries={} last={:?}", d.source, d.path, d.exists, d.entries, d.last_modified);
            }
        }
    }
}
