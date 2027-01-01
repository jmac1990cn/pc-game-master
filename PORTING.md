# Tauri 2 重写移植说明（Electron 1.0.5 → Rust）

源仓库：https://github.com/jmac1990cn/pc-game-master （`main` 分支，`package.json` 1.0.5）
对照源码：工作区 `pcm-src/`（未改动的原 Electron 版，供逐模块对照）

## 目录结构

```
pc-game-master/
├─ renderer/                 # 原 Electron 渲染层（原样复用，仅新增 api.js 适配层）
│  ├─ api.js                 # 新增：window.api → Tauri invoke/listen 适配
│  ├─ app.js / screensaver.js / style.css / index.html
│  └─ assets/
└─ src-tauri/
   ├─ Cargo.toml
   ├─ tauri.conf.json        # 窗口 1280x720 全屏、identifier=com.wangzong.pcgamemaster
   ├─ capabilities/default.json
   ├─ icons/
   └─ src/
      ├─ main.rs             # 入口（release 隐藏控制台）
      ├─ lib.rs              # 用户数据目录、pcm:// 自定义协议、插件、命令注册
      ├─ commands.rs         # 全部 Tauri 命令（对应 preload 的 window.api）
      ├─ store.rs            # config.json 读写（Value 模型，保留全部旧字段）
      ├─ games.rs            # 游戏列表合并 build_all / 首页排序 apply_home_order / 本地 URL
      ├─ state.rs            # AppState：store + 扫描缓存 + 最近列表
      ├─ log.rs              # userData/logs/pc-game-master.log
      ├─ registry.rs         # Win32 注册表读取（winreg 直连，替代原 reg.exe 子进程 + GBK 解码）
      ├─ scanner.rs          # 多平台扫描（Steam / Epic / 战网 / 育碧 / Xbox / 文件夹）
      ├─ procs.rs            # 进程枚举（Toolhelp 快照拿进程名 + 完整 exe 路径，替代 tasklist / PowerShell WMI）
      ├─ platform.rs         # 平台客户端检测 / 启动器定位 / 就绪等待（原 platform.js）
      ├─ launcher.rs         # 启动决策 / 提权 / 修改器联动 / 关闭修改器（原 launcher.js）
      ├─ playtime.rs         # Steam localconfig 时长 / 进程监视会话 / 退出结算（原 playtime.js）
      ├─ savesdir.rs         # 存档目录探测（自定义 / Steam 云存档 / 文档 / AppData / 安装目录，原 savedir.js）
      ├─ vdf.rs              # VDF 文本级块解析 / 查找 / 转义（playtime / steamlaunch 共用）
      ├─ steamlaunch.rs      # Steam 启动项 LaunchOptions 双向同步 / 备份 / %command%（原 steamlaunch.js）
      ├─ netfetch.rs         # 带系统代理的 HTTP 客户端（reqwest blocking + 读注册表 ProxyEnable/ProxyServer）
      ├─ metadata.rs         # Steam 商店 API 中文化 / 手柄支持 / CDN 封面背景 logo 下载缓存（原 metadata.js）
      ├─ dlc.rs              # DLC 清单与中文名（Steam manifest ∩ 商店清单 / IStoreBrowseService / Epic .item / 缓存）
      ├─ winfocus.rs         # 启动后把游戏窗口抢到前台（EnumWindows + 阶梯激活，原 winfocus.js）
      ├─ audio.rs            # 默认音频输出设备枚举 / 切换（COM IMMDeviceEnumerator + IPolicyConfig）
      └─ autostart.rs        # 开机自启（HKCU\...\Run 写删）
```

## 关键约定

- **用户数据目录不变**：`%APPDATA%\PC Game Master`（启动时若存在 `游戏管家` 目录会自动改名迁移），直接复用 Electron 版 `config.json`、`assets/`、`metadata`、`playtime`。
- **配置兼容**：Rust 侧用 `serde_json::Value` 读写 config.json，未知字段原样保留；`save()` 先写 `.tmp` 再改名。
- **图片加载**：WebView2 在 `http://tauri.localhost` 页面下禁止加载 `file://`，改为自定义协议 `pcm://` → Windows 实际请求 `http://pcm.localhost/<百分号编码路径>`，只放行图片扩展名。
- **前端不改**：`app.js` / `screensaver.js` 一行未动；`index.html` 仅在脚本列表最前面加入 `api.js`。

## 工具链（本机已装）

- Rust 1.100.1，默认工具链 `stable-x86_64-pc-windows-gnu`（无管理员权限，装不了 MSVC Build Tools，改用 GNU 目标）
- `RUSTUP_HOME=D:\rust\rustup`，`CARGO_HOME=D:\rust\cargo`，`CARGO_TARGET_DIR=D:\rust\target\pc-game-master`（C 盘只剩 2.8GB，构建产物必须放 D 盘），均已写入用户环境变量
- Cargo 源替换为 `rsproxy.cn` 稀疏索引（`D:\rust\cargo\config.toml`）
- MinGW 工具链在 `D:\rust\mingw`（GCC 15.1 + binutils 2.44 + mingw-w64-crt + libwinpthread + windows-default-manifest，已加入用户 PATH）：
  - `gcc.exe` / `cc1.exe` 供 `windres` 做资源预处理（tauri-build 编译图标/清单必需）
  - `ld.exe` 等 binutils 供 GNU 目标链接
- 构建命令（当前终端若未刷新 PATH）：
  ```
  cd pc-game-master\src-tauri
  cargo build
  ```
  产物：`D:\rust\target\pc-game-master\debug\pc-game-master.exe`

## 启动验证记录（2026-12-15）

- 首次成功编译并启动，窗口标题 `PC Game Master`，WebView2 正常渲染原前端界面（顶栏/搜索/添加/扫描/刷新/大屏模式/设置），主进程内存约 30MB
- 读取到旧版 `%APPDATA%\PC Game Master\config.json`（旧配置为桌面模式，窗口按设置呈 1280×720 窗口化）
- 诊断日志正常追加：`[app] 启动 PC Game Master v1.0.5 ...`、`[scan] 启动扫描完成，共 0 款游戏`
- ⚠️ 在工具沙箱里启动的进程会被 Chromium 沙箱卡住（WebView2 停在 `AddScriptToExecuteOnDocumentCreated`），设环境变量 `WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=--no-sandbox` 即可通过；普通用户双击启动不需要该变量

## 移植进度

### 阶段 1：骨架（已完成，已编译启动验证）
- [x] Tauri 2 工程 + 编译运行（窗口 + WebView2 渲染 + 旧配置读取 + 日志）
- [x] `renderer/api.js` 适配层：`window.api` 全量 40+ 方法映射
- [x] `pcm://` 自定义协议提供本地图片
- [x] store.rs：settings / 单游戏配置 / 手动游戏 / 隐藏列表 / 元数据 / 游玩时长记账
- [x] games.rs：build_all 合并、首页 5 席位排序、本地路径 → URL
- [x] 命令：games_scan / games_get / settings_* / game_set_config / game_add_manual / game_remove /
      game_add_games / game_hide / game_unhide / game_hidden_list / dialog_* / window_* / shell_* /
      power_*（重启、退出、关机、取消关机）/ game_search_save_online / game_set_dlc_manual /
      metadata_library / metadata_stats / app_memory_info / app_trim_memory / audio_list
- [x] 日志写到 userData/logs

### 阶段 2：功能模块逐项移植（已完成）

1. **scanner.rs + registry.rs（已完成，已通过单测与真机验证）**
   - [x] Steam：注册表 SteamPath + libraryfolders.vdf（新旧格式、路径去重）+ appmanifest_*.acf；跳过 Steamworks/运行库组件；DisplayIcon 读 64 位及 WOW6432Node 32 位视图
   - [x] Epic：旧版 ProgramData\Epic\*\Data\Manifests\*.item（稳定版/预览版/任意子目录）+ 新版 EGL v2 `%LOCALAPPDATA%\com.epicgames.eglv2\installations.jsonl` 与标题缓存（catalog-cache / library-cache）
   - [x] 战网：HKCU LaunchOptions（老客户端）+ 卸载表 DisplayName 匹配（国服/新版客户端），`--exec="launch CODE"` 启动命令与 `battlenet://` 兜底
   - [x] 育碧：HKLM 32/64 位 + HKCU Installs 三处登记表 + games 目录兜底；`uplay://launch/<id>/0`
   - [x] Xbox：各盘 XboxGames 目录（MicrosoftGame.config 解析 + 主 exe 挑选）+ MSIX/Appx 包枚举（PowerShell，30 秒超时保护）
   - [x] find_exes 文件夹扫描（SKIP_EXE / SKIP_DIR 过滤，3 层深度，最多 500 条）
   - [x] 11 个单元测试通过（`cargo test`）；另留真机诊断 `cargo test real_machine_scan -- --ignored --nocapture`
   - 真机验证（2026-12-15）：扫描到 8 款 Steam 库游戏（D:\SteamLibrary），跳过 Steamworks Common Redistributables（228980），耗时约 0.6s；界面卡片正常显示，旧隐藏列表过滤后 7 款
2. **launcher.rs + platform.rs + procs.rs（已完成，已通过单测与真机验证）**
   - [x] `platform.rs`：进程检测改为 Toolhelp 快照（1.2 秒短缓存，不再起 `tasklist`）；Steam / Epic / 战网 / 育碧 / Xbox 启动器定位（注册表优先 + 各盘 Program Files 兜底）；`resolve_ready_wait` 归一化 5~120 秒；`ensure_running` 拉起客户端 + 1.5 秒轮询（总超时 45 秒）+ 进程出现后再等就绪
   - [x] `launcher.rs`：`parse_args` / `args_to_shell_string` / `split_quoted_args` / `choose_launch` / `requires_elevation`（≤16MB 全读、大文件头尾各 1MB） / `build_uri_spawn_args` / `build_elevated_spawn_args` / `start_process_safe`（预检提权 + 运行时 EACCES/EPERM/UNKNOWN 兜底提权）
   - [x] URI 启动优先进程内 `ShellExecuteW("open")`（等价 shell.openExternal），失败回退 `cmd /d /c start "" "uri"`（verbatim 参数，标题字面量 `""`）
   - [x] 启动游戏：Epic/育碧走官方 URI、战网拆 `--exec="launch CODE"` 直接 spawn、Steam/手动走 exe 直启并透传参数、Xbox 走 `shell:AppsFolder\...`；修改器 `trainer-first` / `game-first` + 延迟毫秒联动
   - [x] 关闭修改器：Toolhelp 快照 + 原生 UTF-16 路径/进程名精确匹配 + `TerminateProcess`，不再起 PowerShell / WMI / taskkill（中文名、中文路径零失真）
   - [x] `commands::game_launch` 接入：`spawn_blocking` 执行（避免就绪等待卡界面），推送 `launch:status` 进度事件，成功后 `touchLastPlayed` + 刷新列表
   - [x] 16 个新单测通过（共 27 个），新增真机诊断 `cargo test real_machine_platform -- --ignored --nocapture`、`cargo test real_machine_trainer -- --ignored --nocapture`
   - 真机验证（2026-12-15）：平台检测识别到本机 Steam 运行中（`c:/program files (x86)/steam/steam.exe`）与育碧启动器；用 mspaint 的中文名副本走完「启动修改器 → 匹配到 1 个进程 → terminate_trainer 后剩余 0」；应用启动日志正常
3. **playtime.rs（已完成，已通过单测与真机验证）**
   - [x] VDF 文本级块解析（`block_at` / `find_block` 已抽到独立 `vdf.rs`，引号/反斜杠转义、键名忽略大小写，playtime 与 steamlaunch 共用）
   - [x] Steam 时长：`HKCU\Software\Valve\Steam\SteamPath` → `userdata\<账号>\config\localconfig.vdf`，解析 `Playtime` / `Playtime2wks` / `LastPlayed`（秒），多账号取最大值，120 秒缓存；拿不到 Steam 目录时不写缓存
   - [x] games.rs 合并：仅 `platform==="steam"` 按 appid 对齐 Steam 时长；`playtimeMinutes`（Steam 优先、本地兜底）、`playtimeSource`、`playtime2wks`（Steam Playtime2wks 优先，否则本地近 14 天会话）、`lastPlayed`（本地 ms 与 Steam 秒×1000 取较新）
   - [x] 进程推断：`candidate_names`（BFS 3 层、目录预算 400、名字上限 40、SKIP_DIR / SKIP_PROC 过滤）、`game_dirs`（统一小写反斜杠、带尾 `\`）、`match_running`（进程名或安装目录前缀）
   - [x] 探测 `real_probe`：Toolhelp 快照取进程名/完整 exe 路径（替代 tasklist + PowerShell），按 PATH_CHECK_EVERY=3 节流路径核对；证据不足返回 skip/unknown 不误判退出
   - [x] 会话状态机：独立后台线程 + Condvar 唤醒；POLL 10s / 见到进程后 3s；退出前 EXIT_CONFIRM 2s 强确认；启动宽限 6 分钟（undetectable / never-started）；上限 24h（timeout）；不足 1 分钟不计入
   - [x] `begin_session` / `get_active_session` / `end_session`（manual）/ `is_running_now`；`superseded` 先同步结算旧会话再开新会话
   - [x] `commands::game_launch` 接入：启动成功后 `begin_session`，onEnd 里 `addPlaytime`（counted 时）→ `terminate_trainer`（superseded 也关）→ 未确认启动只刷新列表；确认退出后刷新缓存、`memory:restore`、窗口 `unminimize/show/set_focus`、`restoreBigScreenOnExit` 时写回 `mode=fullscreen` 并推送 `window:toBigScreen`、`games:updated`
   - [x] 退出收尾：`power_quit` / `power_restart` 与主窗口 `CloseRequested` 调用 `end_session()`（manual 结算、关闭修改器）
   - [x] 6 个新单测（VDF 解析、Steam 时长解析、候选名/目录前缀、进程匹配、会话生命周期含误报/never-started/undetectable/manual/superseded、当前进程实测探测），共 33 个测试通过；真机诊断 `cargo test real_machine_steam_playtime -- --ignored --nocapture`
   - 真机验证（2026-12-15）：解析本机两个 Steam 账号 localconfig，共 417 条记录（Dota 2 884045 分钟、CS2 25026 分钟等）；应用启动正常（日志：Steam 8 款 → 过滤后 7 款）
4. **savesdir.rs（已完成，已通过单测与真机验证）**
   - [x] `name_variants`：原名 / 英文名 / 安装目录名 / exe 名（去 `.exe`）；去非法字符、去副标题（`:` `：` `-` `–` `—`，头和原名按 `>=2` 字符保留）、去空格、空格换下划线；去重保序、过滤过短、上限 24
   - [x] `find_save_dirs` / `find_save_dirs_with`（可注入 `SaveEnv` 与 Steam 账号根便于单测）：自定义（force 保留不存在项）→ Steam 云存档（仅 `platform=="steam"` 且有 appid：`userdata\<账号>\<appid>` 与 `remote`）→ 保存的游戏 → 我的文档（`My Games` 与 `Documents`）→ AppData（Roaming/Local）→ LocalLow → 安装目录（常见存档子目录 + 前 6 个名称变体）
   - [x] 规范化去重（小写键 + 斜杠归一）、`describe`（条目数 + 前 40 项最大 mtime 毫秒，`lastModified` 无则 null）、按来源权重 + 修改时间倒序、最多 12 条
   - [x] `commands::game_save_dirs` 返回 `{ ok, dirs, custom }`（序列化字段 `path/source/exists/entries/lastModified`）；`game_open_save_dir` 不传 target 时取探测到的第一个存在目录，目录不存在 / 打开失败返回可读提示
   - [x] 5 个新单测（名称变体、describe、自定义缺失目录回显并排首位、多来源顺序/去重/上限、Steam 云存档平台门控），共 45 个测试通过；真机诊断 `cargo test real_machine_save_dirs -- --ignored --nocapture`
   - 真机验证（2026-12-15）：Dota 2 探测到 2 个目录（`userdata\86783296\570` 与 `remote`，均存在）、CS2 同理；应用构建并启动冒烟正常
5. **metadata.rs + netfetch.rs（已完成，已通过单测与真机验证）**
   - [x] `netfetch.rs`：reqwest 0.12 blocking（native-tls / Windows schannel；改用 native-tls 是因 rustls 的 ring 在 GNU gcc 下缺 `stddef.h`）；读 `HKCU\Software\Microsoft\Windows\Internet Settings` 的 `ProxyEnable/ProxyServer` 并 `Proxy::all`；`network_label()` 供前端显示（有代理 `chromium`，否则 `node`）
   - [x] `get_json`（超时 + 重试，区分 network 错误与服务端答复）、`download_to` / `download_detail`（按文件头魔数修正图片扩展名）、`probe_detail`、`url_encode_component`
   - [x] `metadata.rs`：`asset_candidates`（cover 11 条：3 个 CDN 名 × 2 图床 + storeBackground/headerImage/screenshot + header.jpg；background 8 条；logo 4 条）；`resolve_asset` 多候选 + 网络错误预算 2，只有服务器明确答复才记 `tried`；`fetch_and_store` 落盘 `assets/<appid>/`，版本号 `META_V=2 / ASSET_V=4 / CTRL_V=2 / DETAIL_V=2`
   - [x] 商店 API appdetails `cc=us&l=schinese` → english → 国区兜底（详情不能带 `filters=basic`）；`localize_names` 每批 12 个只更新 `name/nameEn/nameTried`；`pick_controller_support` 归一手柄支持；`build_controller_support_url`
   - [x] 后台预热 `warm_metadata`（线程 `metadata-warm`：先中文化再补图），`scan` 末尾触发；`LOCALIZING/ENRICHING` 防重入、名称缺失 2 分钟 TTL
   - [x] 命令：`metadata_query`（缺失项按需补抓返回 `{ok,missing,meta}`，图片转 `pcm://` URL）、`metadata_localize_now`（强制重抓）、`metadata_stats`（已接入 `metadata_library` / `metadata_search_backgrounds`）
   - [x] `game_set_config` 的 `customBackgroundUrl` 经 `netfetch::download_to` 下载到 `assets/<id>/background.<ext>` 再写 `customBackground`
   - [x] 3 + 6 个新单测；真机诊断 `cargo test real_machine_metadata_fetch -- --ignored --nocapture`：appid 570 抓到 name=Dota 2，cover.jpg / background.jpg / logo.png 落盘，localize updated=1
6. **dlc.rs（已完成，已通过单测与真机验证）**
   - [x] Steam：`parse_installed_dlc` 解析 `appmanifest_*.acf` 的 `InstalledDepots` 块（大小写敏感的 `"dlcappid"`，与原 JS 一致）+ `fetch_store_dlc_list`（appdetails `dlc` 数组）/ `fetch_dlc_names`（IStoreBrowseService.GetItems/v1 批量中文名）
   - [x] Epic：`is_epic_dlc_of`（`.item` 的 `AppCategories` 含 `dlc` 且 `MainGameAppName` 等于本体）
   - [x] 缓存 `dlc-cache.json`（`is_cache_fresh` / `read_dlc_cache` / `write_dlc_cache` / `clear_dlc_cache`，与旧 Electron 版格式兼容）；手动清单 `merge_manual`
   - [x] `get_dlc` 四路分发（Steam / Epic / steam-appid / 不支持），输出 `{ok,platform,supported,source,appid,items,installed,uninstalled,note,manual,cached,ts,stale}`；`game_dlc` 命令 async 包装
   - [x] 6 个新单测；真机诊断 `cargo test real_machine_steam_dlc -- --ignored --nocapture`：Dota 2 联网拿到 2 项 DLC（1241930、652720）
7. **vdf.rs + steamlaunch.rs（已完成，已通过单测与真机验证）**
   - [x] `vdf.rs`：`block_at`（引号字符串内花括号不参与配对、`\` 转义不提前结束字符串）、`find_block`（键名正则转义 + 忽略大小写）、`escape_vdf` / `unescape_vdf`（与 JS `/\\(.)/g → '$1'` 同语义）；playtime.rs 改为复用
   - [x] `steamlaunch.rs`：`locate_apps` 逐层定位 Software/Valve/Steam/apps（绝对字节区间）；`read_from_text`（appid 与 `{` 间用 `\s*` 匹配换行；多账号同名 appid 首个文件优先）；`set_launch_option_in_text` 只增删/替换 `LaunchOptions` 一行，其余字节逐字节保留；`insert_with_newline` / `infer_indent` 缩进沿用
   - [x] `%command%` 语义：`to_local_args` 只取 `%command%` 之后；`to_steam_value` 保留其前包装命令（gamemoderun / mangohud），清空参数不误删包装
   - [x] 配置文件：`HKCU\Software\Valve\Steam\SteamPath` + `userdata\<账号>\config\localconfig.vdf`，ActiveUser 当前账号排最前、其余按 mtime 新→旧；`read_all` 60 秒缓存、写回后自动失效；`is_steam_running` 复用 platform 进程检测
   - [x] `write`：未找到配置 / 结构无法识别 / 同值幂等 / 读取失败 / 写入失败均返回可读 `message`（`ok/changed/steamRunning/file/backup/message`）；写前先复制 `.glbak` 备份再写 UTF-8；Steam 运行中返回「重启 Steam 后生效」提示并写日志
   - [x] 接入：`games.rs` 读 `read_all(false)` 填 `steamLaunchOptions`，`launchArgs` 三者兜底 `cfg → 手动记录 → to_local_args(steamLaunchOptions)`；`commands::game_set_config` 处理 `syncSteam`（不落盘）仅对 Steam 平台写回，返回 `steamSync`
   - [x] 7 个新单测（`%command%` 换算、读解析转义/大小写、纯文本增删改/转义回读、临时 Steam 目录完整读写-备份-幂等-清空链路、多账号 ActiveUser 优先、当前进程 VDF 边界），共 40 个测试通过；真机诊断 `cargo test real_machine_steam_launch -- --ignored --nocapture`（只读不写）
   - 真机验证（2026-12-15）：本机 2 个 Steam 账号读到 2 条 LaunchOptions（appid 70 `-console`、appid 570 `-perfectworld`）；应用构建并启动冒烟正常
8. **winfocus.rs（已完成，已通过单测与真机验证）**
   - [x] `focus_game_window`：`resolve_wait_ms` + `window_targets`（playtime 候选名小写 + `game_dirs`），后台线程轮询
   - [x] Windows 实现直接调 user32：`EnumWindows` 回调按进程 pid 匹配，阶梯激活（`AttachThreadInput` + `SetForegroundWindow` + `BringWindowToTop` → 发 ALT 键再抢 → `SwitchToThisWindow` → 临时置顶翻转），以「前台窗口 pid 属于目标进程」为成功判据
   - [x] `FOCUS_GEN` 代数令牌：新启动的监视线程自动顶掉旧线程；`game_launch` 按 `focusGameOnLaunch` 配置调用并写日志 tag `winfocus`
   - [x] 3 个新单测；真机诊断 `cargo test real_machine_foreground_pid -- --ignored --nocapture` 正常
9. **audio.rs（已完成，已通过单测与真机验证）**
   - [x] 手写 COM vtable（`IMMDeviceEnumerator` / `IMMDeviceCollection` / `IMMDevice` / `IPolicyConfig`），`CoInitializeEx(COINIT_APARTMENTTHREADED)` + RAII `CoUninitialize`
   - [x] `list_devices`：端点友好名读注册表 `HKLM\...\MMDevices\Audio\Render\<guid>\Properties`（`{a45c254e-...},2` 与 `{b3f8fa53-...},6`）；`is_supported` / `endpoint_guid` / 30 秒默认设备缓存
   - [x] `set_default`：`IPolicyConfig::SetDefaultEndpoint` 对 role 0..3 全部设置；`audio_list` 命令返回 `{ok,default,devices,settingsDefault,supported}`
   - [x] 游戏音频联动：`game_launch` 启动前 `apply_game_audio` 切换默认设备（失败不阻断启动），启动失败自动 `restore_audio`；运行期守护线程（60 秒后核查一次、最多纠正 3 次）；退出（`on_session_end`）与 `before_exit` 还原；`audio_apply` 手动切换会解除本次会话守护
   - [x] 4 个新单测；真机诊断 `real_machine_audio_devices`（4 个设备，默认 Rapoo Gaming Headset）与 `real_machine_audio_set_default_noop`（把当前默认再设默认成功）
10. **其它（已完成，已通过单测与真机验证）**
   - [x] 单实例：`tauri-plugin-single-instance`，第二实例拉起第一实例窗口（unminimize / show / set_focus）后自动退出（已实机验证）
   - [x] 开机自启：`autostart::apply_login_item` 写/删 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` 的 `PC Game Master` 值（不再调 `schtasks`）；`settings_set` 的 `openAtLogin` 与启动 setup 均接入
   - [x] 内存统计：`procs::memory_info`（Toolhelp 快照 + 父进程树 + `GetProcessMemoryInfo`，子进程工作集并入 rendererMB），`app_memory_info` 返回 `{mainMB,rendererMB,gpuMB,totalMB}`
   - [x] 启动后最小化恢复：`trim_memory(app, force, minimize)` 发 `memory:trim` 并 1.5 秒后最小化；游戏结束 `restore_after_game` 与 `memory:restore` 事件；退出恢复大屏（`restoreBigScreenOnExit` → 写回 `mode=fullscreen` + 发 `window:toBigScreen`）
   - [x] 退出收尾：`CloseRequested` / `power_quit` / `power_restart` 统一走 `commands::before_exit()`（停音频守护 → 还原音频 → 结束游玩会话）
   - [x] `procs` 新增 1 个单测
11. **验收**
   - [x] `cargo test`：**69 passed; 0 failed; 11 ignored**（ignored 为真机诊断，`cargo test -- --ignored --nocapture` 单独跑）
   - [x] 真机冒烟：启动扫描 7 款、后台中文化 网络正常、`metadata_query` 命中、单实例第二实例自动退出、无残留进程
   - [x] 打包：`src-tauri/tauri.conf.json` 已配 NSIS（`currentUser` / `SimpChinese`）；本机用 `npx @tauri-apps/cli@^2 build`（CLI 装在 `D:\rust\tauri-cli`，`LOCALAPPDATA` 重定向到 D 盘）实际产出 NSIS 安装包（2.04 MiB）与 release 主程序（6.0 MB），release 版启动冒烟通过（扫描 7 款、中文化 `networkOk=true`、无残留进程）；安装包副本放在 `release/PC Game Master_1.0.5_x64-setup.exe`（已 gitignore）
   - [x] GitHub Actions：`.github/workflows/release.yml`（tag `v*` 触发，windows-latest，构建 NSIS 并上传 Release 资产）

### 缺陷修复记录（2026-12-15）

- **封面/背景不显示（桌面网格无封面、大屏无背景）**：`games.rs::build_all` 里 `final_cover/final_background/final_logo` 误从扫描原始对象 `g` 取值（Steam 扫描结果的 cover/background 是远程 CDN 地址、logo 为空），应取合并信息库后的 `merged`；已改为读 `merged`，并仅接受真实存在、能转成 `pcm://` 的本地图片。`metadata.rs` 的 `needs_asset_retry`/`needs_local_image` 增加本地文件存在性检查（新增 `missing_local_assets`），图片被删/目录变更后会重新抓取。
- **最近游玩显示成别的游戏（实为 Dota 2）**：`config.json` 的 `games["steam:570"].appid` 被历史误填为 `4623570`，原解析顺序 `g.appid → cfg.appid → steam:id` 让配置覆盖了 Steam 游戏 id。现 Steam 平台一律以 `steam:<appid>` 为权威 appid；`store::normalize_config` 启动时自动纠正 `steam:*` 下不一致的 `appid`；`game_set_config` 对 `steam:*` 忽略外部传入的 appid。
- **旧目录「游戏管家」的历史图片路径**：`store::normalize_config` 启动时把 `metadata` 中 `...\Roaming\游戏管家\...` 开头的 cover/background/logo 路径改写为当前 userData（目录改名迁移后文件实际存在），迁移结果有变化时立即写回 config.json。

## 已知限制
- 本机 C 盘空间紧张，Tauri CLI、NSIS 与打包缓存需放/重定向到 D 盘（CLI 在 `D:\rust\tauri-cli`，`LOCALAPPDATA=D:\rust\localappdata`）；或直接用 GitHub Actions 构建。
- 本机无管理员权限且系统策略禁止 `schtasks.exe`：开机自启只写 HKCU Run 值，不清理旧版遗留的任务计划项。
- `cargo build` / `cargo test` 零编译警告（已清理 6 条 dead_code：删除 `games::vopt_str`、`log::log_path`、`store::backgrounds_dir`、`store::metadata_count`，`scanner::now_nanos` 移入测试模块，`winfocus::FocusResult.dirs` 删字段，`platform::EnsureResult` 的 `ok/started` 改为在 `game_launch` 中写诊断日志）
- 沙箱/受限环境里启动的 WebView2 需 `WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=--no-sandbox`；普通双击启动不需要。

---

# 原生 egui 重写（native/，2026-12-15）

## 背景与目标

Tauri 2 版功能完整，但 WebView2 多进程（浏览器 / GPU / 渲染 / 工具进程）常驻约 **408MB** 内存。为彻底去掉 WebView2，用 **egui / eframe** 把整个界面用纯 Rust 重画一遍；后端业务模块不改一行，通过 `#[path = "../../src-tauri/src/xxx.rs"] mod xxx;` 直接在 `native` crate 里复用（`store / games / scanner / platform / launcher / procs / playtime / winfocus / audio / autostart / metadata / dlc / netfetch / registry / savesdir / steamlaunch / vdf / log / state` 共 19 个模块）。

## 目录

```
pc-game-master/native/
├─ Cargo.toml          # eframe 0.32（glow + default_fonts）、egui 0.32；release: opt-level "s" + lto + strip + panic=abort
└─ src/
   ├─ main.rs          # 入口：单实例互斥（CreateMutexW）、窗口 1280x720、图标、注册全部 #[path] 模块
   ├─ backend.rs       # 原 commands.rs 的命令逻辑移植（所有耗时操作走线程 + 事件通道 Ev）
   ├─ app.rs           # App 状态机：事件处理、键盘/手柄输入、导航、屏保计时、主循环（eframe::App::update）
   ├─ theme.rs         # 颜色常量、字体注册（微软雅黑常规/粗体 + Segoe UI Symbol 兜底）、egui 深色样式、封面绘制辅助
   ├─ views.rs         # 顶栏 / 侧栏 + 嵌入详情页（桌面模式）/ 大屏模式卷轴 / 详情页（含 DLC 折叠区）/ 屏保 / 电源菜单 / 关机条 / 状态条
   ├─ modals.rs        # 管理（资料/图片/启动/存档 4 页）、设置（常规/平台与扫描/音频/资料/已隐藏 5 页）、添加、扫描、存档、启动参数、电源确认、手柄自检
   └─ images.rs        # 图片纹理缓存：pcm:// → 本地路径 → image 解码 → 缩放 → ctx.load_texture，LRU 上限 96MB
```

## 关键决策与踩坑

- **eframe 0.32 而不是 0.38**：0.38 把 `eframe::App` 改成 `ui()/logic()` 新拆分，`Context::screen_rect/style/input` 多处移除，改动面过大；0.32 与既有代码兼容（`update(&mut self, ctx, frame)`、`ctx.set_style_of`、`ViewportCommand::Fullscreen/Minimized/InnerSize/OuterPosition` 等）。
- **强制深色**：eframe 会跟随系统浅色主题把控件样式覆盖回默认浅色，`theme::setup` 里 `ctx.set_theme(ThemePreference::Dark)` + `set_style_of(Dark/Light)` 同时写入。
- **字体**：微软雅黑缺 `▾ ⟳ ↻ ⚠ ✕` 等符号，注册 `seguisym.ttf` 作为兜底；`⏻` 连 Segoe UI Symbol 也没有，电源按钮直接写「电源」。
- **字体内存**：epaint 对 `FontData::from_owned` 会再 clone 一份字节给 ab_glyph（微软雅黑 19.7MB + 粗体 16.9MB 翻倍约 78MB）；改为 `Box::leak` + `FontData::from_static`（Cow::Borrowed）只保留一份，整进程省约 36~40MB。
- **字体子集（最终方案，见下节）**：不再读取系统字体，改用内嵌的 Noto Sans SC / Symbols 2 子集（共约 4.4MB 静态字节、零堆分配），进程工作集再降约 27MB。
- **屏保不触发**：egui 无输入时会休眠不跑帧，`tick_screensaver` 里必须 `ctx.request_repaint_after(500ms)` 才能按时检查空闲时长。
- **手柄**：gilrs 0.11（`next_event()` 单个事件、`connected_gamepad(id)`）；左摇杆/十字键加了按住 420ms 后 130ms 连发。
- **单实例**：`CreateMutexW("Local\\PcGameMasterNativeSingleInstance")`，第二实例 `ShowWindow(SW_RESTORE)` + `SetForegroundWindow` 唤出旧窗口后退出。
- **`#![windows_subsystem = "windows"]`** 无条件启用（debug 也不弹控制台）。
- **封面圆角与选中光晕**：封面图最初用 `Painter::image` 直接画直角矩形，会盖住卡片圆角（详情页海报/侧栏/弹窗预览同理），选中时四角露到圆角描边框外。改为 `RectShape::filled(...).with_texture(...)`（按 `CornerRadius` 裁剪且带抗锯齿）统一封装成 `theme::paint_cover_round`；选中态则用 `RectShape::with_blur_width(18)` 做一圈柔和外发光（内半被卡片盖住），替代原来的双线描边环。
- **背景压暗渐变的网格线**：最初 `paint_vgradient` 用「多条半透明横条 + 每条向下多画 0.5px 防缝」拼接，半透明重叠处反而更暗，详情页底部 18 条会在背景上留下等距暗线（每屏高 4% 一条）。改为单个 quad + 顶点色插值的 Mesh 渐变，既无缝也把十几次 draw 合成一次。

## 功能平移清单（均已真机逐项点验）

桌面模式主界面（顶栏品牌 / 搜索 / 平台筛选 / ＋添加 / 扫描 / 刷新 / 大屏模式 / 设置 / 电源；左侧游戏列表；右侧当前选中游戏的嵌入式详情页：背景大图 / 平台 / 标题 / 统计 / 手柄支持 / 路径 / 启动游戏 · 管理 · 存档 · 目录 · 隐藏(/移除) / 攻略按钮组 / DLC 折叠区；不含竖版海报图）、大屏模式（背景铺满 + 底部横向卷轴 + 选中放大，切回桌面模式）、详情页（背景 / 海报 / 标题 / 平台 / 统计 / 手柄支持 / 路径 / 启动 / 管理 / 存档 / 目录 / 隐藏 / 移除 / 攻略按钮组 / DLC 折叠区与勾选写回）、设置 5 页（含改屏保分钟数写回 config、立即释放内存、手柄自检）、管理 4 页（含 Steam appid 查询补全、本地封面/背景、音频通道、修改器、启动参数、Steam 启动项同步、存档目录）、添加（appid 查询补全预览）、扫描、存档、电源菜单与关机确认 / 取消、屏保（空闲触发、5s 轮播、任意输入退出）、搜索框输入过滤、隐藏与恢复、启动游戏全链路（启动成功 → 最小化 1.5s 后触发 → 游玩会话开始 → 会话结束结算写回 playtime → 按 `restoreBigScreenOnExit` 回到大屏模式）、状态提示 2.6s 自动消失。

## 内存实测（release，本机 Windows 11）

| 版本 | 形态 | 空闲工作集 |
|---|---|---|
| Tauri 2 版（WebView2） | 多进程 | 约 408 MB |
| native egui 版（字体优化前） | 单进程 | 约 151 MB |
| **native egui 版（当前）** | **单进程（13 线程）** | **约 115 MB**（桌面模式 / 大屏模式切换基本不变） |

- release 产物 `target/release/pc-game-master.exe` 约 6.7 MB（strip + lto + opt-level "s"）。
- debug 版约 152MB（含调试信息，仅用于开发）。
- 启动后内存曲线：0.5s 约 85MB → 1.0s 约 101MB → 1.5s 稳定约 115MB，之后不增长。

## 构建

```
cd pc-game-master/native
cargo build            # 调试版
cargo build --release  # 发布版：D:/rust/target/pc-game-master/release/pc-game-master.exe
```

本机无 MSVC，沿用 GNU 工具链（`RUSTUP_HOME=D:/rust/rustup`、`CARGO_HOME=D:/rust/cargo`、`CARGO_TARGET_DIR=D:/rust/target/pc-game-master`、`PATH` 加 `D:/rust/mingw/bin`）；`cargo build` / `cargo build --release` 均 0 warning。GitHub Actions 的 `.github/workflows/release.yml` 新增 `native` 任务，tag 触发时同时构建并上传 `pc-game-master.exe`。

## 已知限制 / 待真键盘确认

- 脚本合成的 F10 / F11 按键未能把窗口切为大屏 / 全屏（疑似合成 F10 被系统窗口菜单截获）；顶栏「大屏模式 / 桌面模式」按钮切换已验证正常，键盘快捷键待真实按键确认。
- egui 文本编辑框使用自带 IME 候选窗（系统输入法正常弹出）。
- Emoji 图标（如 🧩）不在 Segoe UI Symbol 中，个别按钮只保留文字。
- 托盘行为与原版一致（最小化到任务栏，无托盘图标）。


## 字体子集化（第二轮内存优化）

在 `from_static` 之后，微软雅黑本体 19.7MB + 粗体 16.9MB 仍整份常驻（约 37MB）。现在改为**内嵌子集字体**并把 eframe 的 `default_fonts` 特性关掉：

| 文件（`native/assets/fonts/`） | 来源（均 SIL OFL 1.1，可内嵌分发） | 大小 |
|---|---|---|
| `NotoSansSC-Regular.subset.ttf` | Noto Sans SC VF → 实例化 wght=400 → 子集 | 2.12 MB |
| `NotoSansSC-Bold.subset.ttf` | Noto Sans SC VF → 实例化 wght=700 → 子集 | 2.11 MB |
| `NotoSansSymbols2.subset.ttf` | Noto Sans Symbols 2 → 子集（20 个符号） | 3.3 KB |

- 字符集：**GB2312 全集（6763 汉字 + 全角符号/假名）+ 源码里出现的全部字符 + 可打印 ASCII + Latin-1**，另加少量标点符号；去掉 `GSUB/GPOS/GDEF/kern` 等 egui（ab_glyph）用不到的表与 hinting。
- `theme::setup` 直接用 `FontData::from_static(include_bytes!(...))` 注册三套字体（`cjk` / `cjk_bold` / `sym`），`Proportional`、`Monospace` 用 `[cjk, sym]`，`bold` 用 `[cjk_bold, sym, cjk]`；关闭 `default_fonts` 后不再内嵌 Ubuntu/Hack/NotoEmoji（省约 2MB 二进制）。
- 文案微调：`↻ 更新` 改为 `更新`，提示里的 `⟳ 刷新` 改为 `按钮名刷新`（Noto 无这两个字形）；电源菜单「重启」图标改为手绘圆弧箭头，`✕ / ⏻` 由符号子集渲染（顺带修好了之前 `⏻` 显示成方块的问题）。
- 重新生成：`pip install fonttools` 后运行 `python native/tools/gen_fonts.py`；需要繁体/生僻字可加 `--big5` 或在脚本 `build_charset` 里加字符后重跑。
- 内存（release，本机 Windows 11）：启动 5s 后 **78.4 MB**，打开过详情页加载背景大图后稳定 **≈ 88 MB**（改前约 115 MB）；exe 6.66 MB → 11.09 MB。
- 已知取舍：只覆盖 GB2312 + 源码字符 + Latin-1；若某游戏名含 GB2312 之外的繁体字（GB2312 二级生僻字如「殍」已包含，Big5 专有繁体字如「隻」未含）会显示缺字，按需 `--big5` 重新生成即可。


## 桌面模式右侧重构为嵌入式详情页（2026-12-15 晚）

需求：桌面模式右侧原来是 5 列卡片网格 + 底部操作条，现改为**始终显示当前选中游戏的详情页**（布局对齐大屏全屏详情页），但**不显示竖版海报封面图**。

- `views.rs::paint_detail` 拆成 `paint_detail`（大屏全屏覆盖层，保留海报 + 关闭按钮）与 `paint_detail_embedded(ui, area)`（桌面右侧区域），共用 `paint_detail_view(ui, area, g, embedded)`；所有坐标改为相对 `area`，背景图 / 渐变只铺在 `area` 内。
- 嵌入式模式跳过海报与关闭按钮，信息列从 `area.left() + 52` 开始；背景仍在 `area` 内铺满 + 上下压暗，另加一层 `theme::paint_hgradient` 左侧压暗（`rgba(BLACK,135)` → 透明），保证任意亮色背景图上文字可读。
- 删除桌面网格、底部操作条与 `ACTIONBAR_H` / `grid_scroll` / `desktop_cols`；左侧栏延伸到底并保留封面缩略图列表，单击选中（右侧即时跟随），双击启动。
- 状态同步：`App::sync_desktop_detail()` 在桌面绘制前检查当前选中 id 与 `dlc.id`，变化时调用拆分出的 `load_detail_data()`（DLC 查询 + 缺失背景/手柄支持补全），与全屏 `open_detail()` 共用。
- 详情动作目标抽象为 `detail_target_id()`：大屏全屏详情取 `detail_id`，桌面模式取当前选中游戏；`activate_detail_action_for()` 仅在全屏覆盖层时关闭详情，桌面模式操作后继续留在详情页。
- 交互：桌面模式 ↑↓（/ 手柄十字键上下）切换左侧游戏；←→（手柄左右）在「启动游戏 / 管理 / 存档 / 目录 / 隐藏(/移除)」间切换焦点；Enter / 手柄 A 执行焦点动作（默认「启动游戏」）；M 管理、Y 设置、H 隐藏、F10/F11、滚轮仅滚动侧栏（详情内 DLC 列表自行滚动）。
- 大屏模式行为不变：点击卡片 / Enter 仍打开全屏详情覆盖层（含海报）；切回桌面模式后仍是嵌入式详情。

## 视觉融合：侧栏透明化 + 顶栏透明（2026-12-15 晚）

- 桌面模式改为**选中游戏的背景铺满整个窗口**（含顶栏与侧栏下方）：`paint_home` 桌面分支直接 `paint_background` 全屏，再叠加顶部压暗（120px）、底部压暗（0.72h）与左侧压暗渐变（从左缘 `rgba(9,12,18,205)` 平滑渐隐到 `SIDEBAR_W + (w - SIDEBAR_W) * 0.55`）。
- 侧栏不再画 `PANEL` 底板与右侧分割线，悬停行改为半透明白（`rgba(255,255,255,16)`），与右侧详情自然融合；嵌入式详情不再重复铺背景/渐变（复用桌面全屏那套），避免接缝。
- 顶栏改为**始终透明**：去掉实心 `PANEL` 底与底部分割线（大屏/桌面两种模式一致，按钮与筛选 pill 沿用原有半透明胶囊样式）。
- 去掉顶栏内重复的「PC Game Master」品牌文字（窗口标题栏已显示），搜索框改为左对齐（距左缘 18px），平台筛选紧随其后。


## 手柄体验优化 + 电源菜单切换大屏 + 大屏详情精简（2026-12-15 晚）

- **手柄延迟/卡顿**：原实现只在有按键事件或定时器（屏保 500ms / 摇杆按住 16ms）时重绘，空闲时手柄操作最多等 500ms 才被处理。现 `eframe::App::update` 在检测到手柄（`gp_names` / `gp_axes` / `gp_buttons` 非空）时持续 `request_repaint_after(16ms)`，未连接时 200ms 低频轮询发现新接入；`apply_gp_action` 处理后立即 `request_repaint()`，输入跟手不卡顿。
- **D-Pad 双触发与连发**：去掉 `apply_gp_action` 里的 D-Pad 方向处理，统一由 `tick_gamepad_stick` 按「左摇杆 > D-Pad 按键 > D-Pad 轴」优先级取方向（同一操作不会被按钮 + 轴触发两次）；长按连发从 420ms/130ms 调为 300ms/85ms。大屏模式下上下方向键/摇杆也改为切换相邻游戏（原上下无效）。
- **桌面模式手柄策略**：桌面模式以键鼠为主，手柄仅保留 `Select`（Back/View）调出电源菜单（默认焦点在第一项「切换大屏模式」），菜单内可用方向键 / 摇杆 / A / B / Select 操作；其余按键、摇杆、扳机、Start 在桌面模式一律忽略。
- **电源菜单新增第 4 项**：`mode`「切换大屏模式 / 切换桌面模式」（显示器图标手绘，卡片高度 330→406），键鼠（↑↓←→ + Enter）与手柄（↑↓ + A）均可选择并立即 `toggle_mode()`；对应键盘动作表 `["mode","restart","quit","shutdown"]` 同步更新。
- **大屏全屏详情精简美化**：新增 `paint_bigscreen_detail`，只保留海报、标题、平台胶囊、玻璃质感「游戏时间」卡片（时长 + 来源/最近游玩）与大号发光「▶ 启动游戏」按钮 + 底部操作提示；去掉标签、路径、手柄支持、管理/存档/目录/隐藏、攻略与 DLC 区域。按屏幕高度等比缩放（1080p 基准），`detail_action_count()` 在大屏全屏详情返回 1（仅启动），`M` 等隐藏快捷键仍保留、`Esc/B` 关闭。

### 大屏详情改为四角布局（2026-12-15 晚）

- 左下角两行：游戏名（粗体带投影，在上）+ 圆角海报（阴影描边，在下），整体左对齐贴底。
- 右下角两行：游戏时间（仅白色大字 + 柔和投影，**去掉玻璃卡片底板，完全透明**，在上）+ 大号渐变发光「▶ 启动游戏」按钮（在下），整体右对齐贴底。
- 去掉平台胶囊与底部操作提示；整屏增加底部/左右局部压暗渐变保证角落文字可读，字号随屏幕高度缩放。

### 字体更换为幼圆风格 + 大屏详情去掉暗色遮罩（2026-12-15 晚）

- **字体**：内嵌字体由 Noto Sans SC（常规 + 粗体）改为**寒蝉圆黑体 Regular（Chill Round Gothic，OFL-1.1）**单一子集 `ChillRoundGothic-Regular.subset.ttf`（3.03MB，GB2312 + 源码字符 + ASCII + Latin-1）；`theme::setup` 中 `cjk` 为唯一正文字体，原 `bold` family 也直接映射到同一常规字重 → **全界面圆体且全部不加粗**；符号仍用 `NotoSansSymbols2.subset.ttf`。授权文件 `native/assets/fonts/ChillRoundGothic-OFL.txt`；`gen_fonts.py` 已同步（下载源见脚本头部注释）。
- **大屏详情右下暗色块**：删除全局压暗、底部竖向渐变、左右横向渐变共 4 层黑色半透明遮罩（原右下会出现生硬的暗色矩形边缘）；游戏名与游戏时间改为白色文字 + 双层柔和投影（偏移 1.5px/3px）保证在任意背景上可读，游戏时间完全透明无底板。

### 亮色背景文字描边 + 标题改用 Light 细字重（2026-12-15 晚）

- **亮背景可读性**：新增 `paint_galley_outlined` / `paint_text_outlined`（8 向深色描边 + 下方柔影），大屏详情的游戏名与游戏时间由纯白字改为「白字 + 深色描边」，不再依赖任何暗色遮罩；桌面嵌入式详情标题同样加了淡描边。修正了一个关键问题：`wrap_galley` 若以 `Color32::WHITE` 布局，后续 `Painter::galley` 传入其他颜色不会生效（顶点色已烘焙），标题改为 `Color32::PLACEHOLDER` 布局后再按颜色重着色。
- **字体细化**：新增 `ChillRoundGothic-Light.subset.ttf`（wght 300，寒蝉圆黑体 Light，2.97MB），`theme::setup` 注册 `cjk_light` 并把原 `bold` family（标题 / 按钮 / 列表游戏名等全部 `bold_font()` 调用）映射到 Light，正文字体仍为 Regular（wght 400）；全界面仍无加粗。`gen_fonts.py` 同步支持生成 Regular + Light 两个子集。

### v2.0.1：嵌入 Windows 程序图标与版本资源（2026-12-15 晚）

- **问题**：GitHub Actions 构建出的 `pc-game-master.exe` 只有运行时窗口图标（`ViewportBuilder::with_icon` 加载 PNG），可执行文件本身没有图标资源，资源管理器 / 任务栏快捷方式显示为默认空白图标。
- **修复**：新增 `native/build.rs`，通过 `embed-resource = "3.0"`（MSVC 下调用 `rc.exe`，GNU 下调用 `windres`）把 `native/assets/app.rc` 编译链接进 exe；`app.rc` 包含 `1 ICON "icon.ico"`（来自 `src-tauri/icons/icon.ico`）以及 `VERSIONINFO`（文件版本 / 产品版本 `2.0.1.0`、产品名 `PC Game Master`）。`Cargo.toml` 增加 `build = "build.rs"` 与 `[build-dependencies]`，版本号升至 `2.0.1`。
- **验证**：`ExtractIconExW` 返回图标数 1，`VersionInfo` 读取 FileVersion/ProductVersion 均为 `2.0.1.0`，release 产物约 13.0MB 且行为不变。

### v2.0.2：游戏结束恢复窗口/全屏 + 修复串流时全屏闪烁（2026-12-19）

- **问题 1：游戏结束后管家不能自动最大化 / 不全屏**。根因：启动游戏 1.5 秒后 `trim-minimize` 线程发 `Ev::Minimize` 把窗口最小化，窗口最小化后系统不再送重绘消息、egui `update()` 停跑，游戏结束时后端发来的 `Ev::ToBigScreen` 积压在通道里；且 winit 对已处于全屏状态的 `Fullscreen(true)` 直接忽略，不会顺手还原最小化窗口。
  - `backend::on_session_end` 恢复大屏前新增 `restore_window()`：Win32 `FindWindowW("PC Game Master")` → `IsIconic` 时 `ShowWindow(SW_RESTORE)` → `SetForegroundWindow`，同步还原并置前，不依赖界面帧循环。
  - `Ev::ToBigScreen` 处理改为 `Minimized(false)` + `Fullscreen(true)` + `Focus`，并记录 `restore_pending`，`App::tick()` 最多 2 秒重试（直到视口报告 `!minimized && fullscreen` 或超时），应对窗口管理器吞掉同一拍的全屏请求。
  - `trim_memory` 的 1.5 秒延迟线程醒来先查 `playtime::get_active_session()`，若会话已结束（秒退 / 启动失败 / 被顶替）直接返回，不再最小化，避免把刚恢复的窗口重新收起。
- **问题 2：其他设备串流本机屏幕时，本机管家全屏画面闪烁**。根因：2.0.0 为降低手柄延迟，只要有手柄就 `request_repaint_after(16ms)` 持续 60fps 重绘；Sunshine / Moonlight 等桌面串流会通过 ViGEm 虚拟出 Xbox 手柄，于是串流期间全屏窗口永远 60fps 提交帧，与桌面捕获（DXGI Desktop Duplication）抢帧导致闪烁。（排查中曾怀疑全屏窗口带 `WS_POPUP` 走独占全屏，已核对 winit 0.30.13 源码否定，相关 `winfix.rs` 已删除。）
  - 新增 `native/src/padwake.rs`：后台极轻线程每 8ms 轮询 XInput 包序号（动态加载 `xinput1_4/1_3/9_1_0`，`Cargo.toml` 为 `windows-sys` 增加 `Win32_System_LibraryLoader` 特性，不改 `Cargo.lock` 依赖），仅状态变化时 `ctx.request_repaint()`，变化后维持 160ms 唤醒窗口确保 gilrs（WGI 后台线程）事件被界面取走。
  - `App::update` 去掉「有手柄存在即 16ms 持续重绘」，统一保留 200ms 低频心跳（兜底发现新接入手柄 / 非 XInput 设备）；摇杆按住连发仍由 `tick_gamepad_stick` 以 16ms 刷新，输入延迟体验不变。
- **版本**：`native/Cargo.toml`、`native/Cargo.lock`、`src-tauri` 三处版本号统一升至 `2.0.2`；`app.rc` 的 FILEVERSION/PRODUCTVERSION 与文件/产品版本为 `2.0.2.0`；新增 `.github/RELEASE_NOTES_v2.0.2.md` 并切换 `release.yml` 的 `body_path`。
- **验证**：沙箱无 Rust/MSVC 工具链，改动未经本地编译，靠推送 tag 触发 GitHub Actions `release.yml`（`cargo build --release --locked`）构建验证。

### v2.1.0：预览版转正（2026-12-31）

- 将 `2.1.0-beta.1` ～ `2.1.0-beta.5` 汇总为正式版 `v2.1.0`：版本号 `2.1.0`（`native/Cargo.toml`、`native/Cargo.lock`、`src-tauri/Cargo.toml`、`src-tauri/Cargo.lock`、`src-tauri/tauri.conf.json`），`app.rc` 的 FILEVERSION / PRODUCTVERSION 与文件 / 产品版本改为 `2.1.0.0`。
- 新增 `.github/RELEASE_NOTES_v2.1.0.md`（正式版说明，汇总成就弹窗、五种样式、背景透明度滑条、成就自动截图与截图入口），`release.yml` 的 `body_path` 指向该文件；tag `v2.1.0` 不带 `-beta/-pre` 后缀，工作流自动发布为非预览版并设为 Latest。
- README 去掉「预览版」标记，当前版本改为 **2.1.0**，成就弹窗说明锚点同步更新；各 beta 预览版 Release 保留为 Pre-release 存档。

### v2.1.1：修复串流时全屏白光闪烁（渲染后端 glow → wgpu/DX12）（2027-01-01）

- **现象**：Sunshine + Moonlight 串流本机时（Sunshine 熄灭物理屏、创建 ZakoVDD 虚拟显示器并捕获该画面），只有管家的**全屏模式**在串流端出现白光闪烁；桌面窗口模式正常，本机显示正常。其他软件与游戏串流正常。
- **排查**：
  - 读取本机 Sunshine 配置与日志：Foundation Sunshine 服务模式 + DDX 捕获，串流时物理显示器关闭、启用虚拟显示器（IddCx），`1280x800@60Hz` SDR，DDX 捕获虚拟显示器输出，AMF/AV1 编码。
  - 管家原生版使用 `eframe` glow（OpenGL）后端；v2.0.2 曾通过 `padwake` 把「有手柄就 60fps 重绘」降为事件驱动 + 200ms 心跳，解决了本机全屏闪烁，但串流端仍白闪。
  - 根因判断：Windows 上恰好铺满显示器的无边框 OpenGL 窗口会被显卡驱动当作独占全屏呈现（首次 SwapBuffers 后绕过 DWM 合成；`SDL` issue #11041/#12791、NVIDIA/AMD 社区均有记录）。本机物理屏能正常处理该路径；在 IddCx 虚拟显示器上该路径与桌面捕获（DXGI Desktop Duplication）不兼容，捕获端间歇拿到未合成帧 → 白光闪烁。DirectX 游戏走 DXGI 翻转模型（DWM 合成）所以不受影响，这也解释了「只有管家全屏、只在串流时」。
- **修复**：
  - `native/Cargo.toml`：`eframe` 特性 `glow` → `wgpu`，新增直接依赖 `wgpu = { version = "25", default-features = false, features = ["dx12"] }`（eframe 关闭了 wgpu 默认特性，需显式启用 DX12 后端）；`native/Cargo.lock` 由 cargo 重新生成。
  - `native/src/main.rs`：`NativeOptions` 指定 `renderer: eframe::Renderer::Wgpu`（仅启用 wgpu 特性时也是默认值）。
  - `native/src/app.rs`：重写 `clear_color()` 返回不透明 `theme::BG`（原 eframe 默认 `rgba_unmultiplied(12,12,12,180)` 半透明清屏），避免半透明清屏帧被采集发白。
- **版本**：`native/Cargo.toml`、`native/Cargo.lock`、`native/assets/app.rc`（`2,1,1,0` / `2.1.1.0`）、`src-tauri/Cargo.toml`、`src-tauri/Cargo.lock`、`src-tauri/tauri.conf.json` 统一升至 `2.1.1`；新增 `.github/RELEASE_NOTES_v2.1.1.md`，`release.yml` 的 `body_path` 指向该文件；README 当前版本改为 2.1.1、exe 体积说明改为约 15MB。
- **验证**：本次在临时目录安装最小 Rust 工具链（`x86_64-pc-windows-gnu`，配合 MSYS2 binutils 的 `dlltool`），本地完成 `cargo check --release` 与 `cargo build --release`（产物约 15.1MB），并在桌面模式下实机启动确认 wgpu/DX12 初始化成功、界面与封面渲染正常（截图核对）。最终发布仍由 GitHub Actions（MSVC，`cargo build --release --locked`）构建。

### v2.1.2：后台挂起（修游戏时后台屏保/降内存）、手柄方向与关机确认（2027-01-01）

- **问题 1：游戏启动自动最小化后仍在后台轮播屏保，且希望游戏运行期更省内存。**
  - 根因：最小化后 `update` 照常跑，`tick_screensaver` 每 500ms 申请重绘并每 5 秒切图轮播；`gilrs` 手柄事件在后台仍走 `apply_gp_action`，游戏里按手柄会悄悄改动管家界面/加载数据；`game_running` 标记会被启动后 1.5 秒内（尚未最小化时）的鼠标/键盘事件清掉，之后空闲计时到点就起屏保（`padwake` 也会被游戏手柄持续唤醒界面）。
  - 修复：`App` 新增 `suspended` 状态与 `padwake_paused: Arc<AtomicBool>`。窗口最小化（含自动最小化）即进入挂起：`update` 只排空 `rx` 与 gilrs 事件（`poll_gamepad(ctx,false)` 不派发动作），不调用 `tick`、不渲染、不轮播；每秒一次低心跳防止 gilrs 队列堆积并等待还原。还原（`viewport.minimized==false`）即 `exit_suspended` 重建列表并恢复。`restore_pending` 期间不误挂起（避免 ToBigScreen 还原首帧视口信息滞后）。
  - 内存：挂起时关闭弹窗/详情页（游戏运行中）、释放图片纹理缓存 `images.clear_big()`、DLC 数据、`filtered` 列表副本（`apply_filter` 在挂起时清空跳过重建），并调用 `EmptyWorkingSet`（`backend::trim_working_set`，`windows-sys` 已有 ProcessStatus/Threading 特性，不改依赖）回收工作集；`Ev::MemoryTrim` 也会延时回收一次。本地实测工作集 761MB → 最小化 13~25MB，还原 36MB 起按需回升。
  - 状态修正：后端 `on_session_end` 新增 `Ev::SessionEnded`（非 superseded），`App` 用它和 `ToBigScreen`/`LaunchDone(ok)` 维护 `game_running`，不再被偶发输入误清。
- **问题 2：电源菜单左摇杆往下拨高亮却往上走。** gilrs 在 Windows WGI 后端 `LeftStickY` 正方向为「上」，`tick_gamepad_stick` 原来按「正=下」映射；改为 `a[1] < -0.6 => dy=1`、`a[1] > 0.6 => dy=-1`，D-Pad Y 轴 `a[3]` 同步反转，与 D-Pad 按钮/键盘一致。
- **问题 3：手柄不能确认关机。** 「关机/重启/关闭」的确认弹窗 `power_confirm` 在 modal 层，手柄没有处理（桌面模式还会被提前 return）。`apply_gp_action` 开头新增 `power_confirm` 分支：A(South) 确认、B(East) 取消，桌面/大屏都生效；`handle_keys` 新增 Enter 确认（Esc 仍走 `hide_all_modals` 取消）。
- **版本**：全部版本号到 `2.1.2`（`native/Cargo.toml`、`native/Cargo.lock`、`native/assets/app.rc` 的 `2,1,2,0`/`2.1.2.0`、`src-tauri` 三处、README 当前版本）；新增 `.github/RELEASE_NOTES_v2.1.2.md`，`release.yml` body_path 切换。
- **验证**：临时工具链本地 `cargo check --release --locked` 通过并完整构建；实机冒烟：桌面模式启动、最小化 66 秒（屏保空闲设 1 分钟）后还原，PrintWindow 截图确认为正常首页（非屏保）且封面正常，工作集 761MB→13MB→36MB。

### v2.1.3：修复启动后 700MB+ 内存占用（弹窗字体预加载）（2027-01-01）

- **现象**：启动后常驻 700MB+，最小化后降到 20~30MB，还原后不回升。
- **排查**：在临时工具链下给原生版挂计数分配器 + 阶段打点实测：空 `eframe/wgpu` 窗口基线工作集约 190MB（显卡驱动共享映射，glow 空窗口也约 200MB）；本程序在 `App::new` 之后 Rust 堆一路涨到约 530MB（活的小块分配，无大块），增长发生在后台线程而非界面绘制。逐项关闭后台子系统定位到 `toast::warm_up()` 启动的成就弹窗线程：`Scene::load()` 用 `fontdue::Font::from_bytes` 加载 msyh.ttc / msyhbd.ttc / simkai.ttf / palab.ttf —— fontdue 会遍历 cmap 把**全部字形的轮廓**解析进 `Vec<Glyph>`（每个字形内含顶点 Vec），CJK 字库展开后累计约 500MB 并常驻。
- **修复**：
  - `native/src/toast.rs`：字形栅格化从 `fontdue` 换成 `ab_glyph`（`FontVec` 仅保存原始字节，按需 `outline_glyph` + `draw` 栅格化当前字符，字形位图缓存到 1/4 像素精度）；`Face` 按 `ab_glyph` 以 `ascent - descent` 为缩放基准换算回 em 口径像素字号（`ab_px = px * height_units / units_per_em`），保证字号/排版与旧版一致。`xmin/ymin` 改用 `px_bounds()`（屏幕坐标系，`ymin` 为相对基线的顶部偏移）。
  - 弹窗字体改为 `LazyFace` 懒加载（首次需要该字体时才从 `C:/Windows/Fonts` 读取），`Scene` 本身在首次弹窗时才 `Scene::load()`；`toast::warm_up()` 仍只负责提前创建线程/分层窗口。QQ 样式只用 title+number（约 12MB），Xbox/PS/Steam/Nintendo 样式只用 ui + ui_bold（约 37MB）。
  - `native/Cargo.toml`：依赖 `fontdue = "0.9"` → `ab_glyph = "0.2"`（epaint 已传递依赖，锁文件仅移除 fontdue 及其独有依赖）。
  - `native/src/images.rs`：纹理缓存键把路径分隔符统一为 `/`（修掉同一背景图正/反斜杠两种 URL 写法导致每帧缓存未命中的问题）。
- **验证**：`cargo test --release toast::` 9 项通过；本地 GNU 工具链 `cargo build --release --locked` 通过；实机（桌面模式）启动工作集 760MB → **212MB**，最小化 7MB，还原 21MB；成就弹窗 `PCM_TOAST_DEMO` 截图核对 wow / xbox 两种样式排版正常（弹窗进程单独运行 24MB / 48MB，改前约 530MB）。
- **版本**：统一升至 `2.1.3`（native Cargo.toml/lock、app.rc `2,1,3,0`，src-tauri 三处，README），新增 `.github/RELEASE_NOTES_v2.1.3.md`，`release.yml` body_path 切换。

### v2.1.4：启动约 5 秒后后台静默整理内存（2027-01-01）

- **需求**：启动完成约 5 秒后在后台静默做一次类似最小化的内存清理，把 100MB+ 的工作集压下来，不影响正常窗口。
- **实现**：`native/src/app.rs` 在 `App::new` 末尾用 `std::thread::Builder`（名 `startup-trim`）起后台线程，`sleep(5s)` 后调用已有的 `backend::trim_working_set()`（Windows `EmptyWorkingSet`），并写一条日志；只执行一次，不改窗口状态、不重建/刷新界面，被回收页面在后续使用时按需换入。
- **验证**：本地 GNU 工具链 `cargo build --release --locked` 通过；实机桌面模式实测（窗口全程可见、未最小化）：启动后 214MB → 6 秒时 3.5MB → 8s 13MB / 12s 15MB → 20s 起约 49MB 稳态（后台元数据与周期重绘重新换入部分页面）。
- **版本**：统一升至 `2.1.4`（native Cargo.toml/lock、app.rc `2,1,4,0`，src-tauri 三处，README），新增 `.github/RELEASE_NOTES_v2.1.4.md`，`release.yml` body_path 切换。

### v2.2.0：新增自动更新（检查 GitHub 正式版 / 下载 / 重启覆盖更新）（2027-01-01）

- **需求**：启动后查询 GitHub 发布页，若正式版版本号高于当前版本则提示升级；支持一键下载并在完成后重启更新；同时提供具体发布页链接，允许用户关闭提示后自行更新；不更新不影响当前版本使用。
- **实现**：
  - 新增 `native/src/update.rs`：
    - `check_latest()` 用 `netfetch::get_json` 请求 `https://api.github.com/repos/jmac1990cn/pc-game-master/releases/latest`（GitHub `/releases/latest` 只返回非草稿、非预发布正式版，代码里仍校验 `draft`/`prerelease`），解析 `tag_name` 按语义版本 (major, minor, patch) 与 `CARGO_PKG_VERSION` 比较，严格大于才提示；资产优先选 `pc-game-master.exe`，否则第一个 `.exe`。返回版本、更新说明、`html_url` 发布页、下载地址与大小。
    - `download_asset()` 流式下载到 `%TEMP%\PCGameMasterUpdate\pc-game-master.exe.part`（进度原子变量、可取消），校验大小与 `MZ` 头后改名；`can_write_dir()` 提前探测程序目录写权限。
    - 更新助手：下载完成后用**新下载的程序自身**以 `--apply-update <原程序路径>` 启动（`CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP`），`main.rs` 最前面拦截该参数执行 `run_apply_update`：等待旧进程退出（重试覆盖 120×250ms），`fs::copy` 覆盖原程序后拉起原路径；覆盖失败也会重新拉起原程序并写 `update.log`，不会弄丢程序。
  - `backend.rs`：`Ev` 新增 `UpdateChecked { info, error, manual }` 与 `UpdateDownloaded { ok, path, message }`；新增 `check_update_async(manual)`（自动检查延迟 2 秒、失败仅日志；手动检查把结果/错误回传界面）与 `download_update_async(info, dest, progress, cancel)`。
  - `app.rs`：`App` 新增 `update: Option<UpdateState>`；`App::new` 末尾启动自动检查；事件处理（提示出现时退出屏保并显示状态）；`dismiss_update()`（关闭提示，下载中同时置取消标志）、`open_update_page()`、`start_update_download()`、`update_primary_action()`、`install_update_and_restart()`（权限检查 → 启动助手 → `before_exit` → 关闭窗口）。`tick` 中驱动下载进度重绘，并在 `Ready` 到达 `apply_at`（下载完成后 1.4 秒）自动安装重启；`tick_screensaver` / `active_layer` 在更新弹窗期间阻止屏保与背景操作。键盘：Enter 主操作、Esc 关闭；手柄：A 主操作、B 关闭、X 打开发布页（桌面模式同样生效）。
  - `modals.rs`：新增 `paint_update_modal`（单 Area 内先画整屏遮罩并拦截点击，再画卡片）：显示当前版本 → 最新版本、更新说明（可滚动）、发布页具体 URL 与「打开发布页」按钮、立即更新/下载进度条/取消/重试/立即重启更新/稍后重启等状态按钮；设置 → 常规 增加当前版本与「检查更新」按钮（`act = check_update`）。
- **版本**：统一升至 `2.2.0`（native Cargo.toml/lock、app.rc `2,2,0,0` / `2.2.0.0`，src-tauri 三处，README），新增 `.github/RELEASE_NOTES_v2.2.0.md`，`release.yml` body_path 切换。
- **验证**：本地 GNU 工具链 `cargo check --release --locked` 无警告、`cargo test --release --locked update::` 3 项通过（版本比较、Release 解析、本地 HTTP 流式下载与大小校验）、`cargo build --release --locked` 通过；临时把版本号改低后实机启动（桌面模式）：自动检查发现 v2.1.4 并弹出更新提示（截图核对标题/版本/更新说明/发布页 URL/按钮），按 Esc 关闭提示后应用正常可用；按 Enter 点「立即更新」后弹窗进入下载中状态（进度条与「取消下载」正常显示，临时目录出现持续增长的 `.part` 文件，因本机访问 GitHub 下载带宽极低未等待下完）；单独验证更新助手 `--apply-update`：旧进程运行时覆盖失败并重试，旧进程退出后成功覆盖目标程序（去掉测试用尾部标记）、拉起新进程并写出启动日志。

### v2.2.1：成就截图延后到闪光结束（2027-01-01）

- **现象**：成就自动截图里的弹窗正好被金色扫光挡住标题/描述文字（用户实测《Half-Life 2》「起锚！」截图，光带压在成就名上）。
- **原因**：`native/src/toast.rs` 的 `CAPTURE_AT` 固定为 `0.55s`，此时扫光（`SHINE_START = 0.20`，`SHINE_DUR = 0.85`，即 0.20~1.05s）正扫到卡面中部，发光（0.15~0.91s）也仍在峰值附近。
- **修复**：`CAPTURE_AT = SHINE_START + SHINE_DUR + 0.05`（约 1.10s），等扫光完全扫出卡面并留 50ms 余量再截图；此时发光已结束、淡入（0.20s）与各平台入场动画（≤0.48s）均完成，仍处于 HOLD 停留段（4.25s 后才开始淡出）。同步更新 `toast.rs` 模块注释与 README 说明。
- **版本**：统一升至 `2.2.1`（native Cargo.toml/lock、app.rc `2,2,1,0` / `2.2.1.0`，src-tauri 三处，README），新增 `.github/RELEASE_NOTES_v2.2.1.md`，`release.yml` body_path 切换。
