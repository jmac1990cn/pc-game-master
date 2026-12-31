# PC Game Master

本软件是由本人借助AI工具编写的一款Windows 平台游戏管理前端。主要目的是把 Steam / Epic / 战网 / 育碧 Connect / Xbox（Game Pass）各平台的已安装游戏聚合成一个大屏启动台，支持自定义封面背景、游戏名中文化、修改器联动启动、存档目录探测、游玩时长统计、音频输出通道切换、空闲屏保与游戏攻略一键检索。与playnite等工具的区别是本工具专注于已安装好的游戏的管理，不做账号登录拉取全游戏库的方案，所有数据拉取更适合中国玩家，本人开发能力有限，仅自娱自乐，欢迎提出意见。

> 当前版本 **2.1.0-beta.2（预览版）**，**纯 Rust 重写**（界面 `egui / eframe` + 原生后端），MIT 协议开源。
>
> 2.1 预览版新增 **成就弹窗**：启动 Steam 游戏后，解锁成就时弹出成就提示条（默认《魔兽世界》正式服 1:1 复刻样式，盾牌数字为全球解锁百分比），可选 Xbox / PlayStation / Steam / Nintendo Switch 风格，支持成就自动截图；Xbox / Epic / 育碧 / GOG / 战网 / EA 等平台可通过本地接口推送。
>
> v2.0 起不再使用 Electron / Node.js，也不再依赖 WebView2：整个应用**单进程**运行，发布物只有一个免安装的 `pc-game-master.exe`（约 13MB）。
>
> **内存占用**（同一台机器实测）：旧 Tauri 2 / WebView2 版约 **408 MB**（多进程）→ v2.0 原生版启动约 **78 MB**、浏览详情后约 **88 MB**。
>
> 移植过程与各模块说明见 [PORTING.md](PORTING.md)。

## 下载与运行

从 GitHub Releases 下载最新 `pc-game-master.exe`，双击即可运行（Windows 10 / 11 x64，无需安装 Node.js、WebView2 或任何运行时）。

配置与缓存仍位于 `%APPDATA%\PC Game Master\`，直接兼容旧版数据。

### 成就弹窗预览

![魔兽风成就弹窗](docs/toast-preview.png)

> 魔兽世界样式（默认）：用插件代码离线渲染的效果（2x）—— 普通成就 / 扫光峰值 / 长标题与无图兜底。

![多平台风格弹窗](docs/styles-preview.png)

> 新增的四种平台风格（左上起顺时针）：Xbox、PlayStation、Steam、Nintendo Switch。

使用前请先读：[成就弹窗说明](#成就弹窗预览版新增)。

## 从源码构建

```bash
cd native
cargo build --release
# 产物：native/target/release/pc-game-master.exe
```

- 工具链：Rust stable，Windows 目标（本地使用 `x86_64-pc-windows-gnu`，CI 使用 MSVC 均可）
- `native/src/`：原生界面与主程序（`app.rs` 状态与输入、`views.rs` 全部界面绘制、`modals.rs` 弹窗、`theme.rs` 主题与内嵌字体、`images.rs` 纹理缓存、`backend.rs` 后台线程与事件、`toast.rs` 成就弹窗渲染、`shots.rs` 成就自动截图、`bridge.rs` 本地成就推送接口）
- `native/src/` 通过 `#[path = "../../src-tauri/src/xxx.rs"]` 复用 19 个纯 Rust 后端模块（扫描、启动、Steam 启动项、DLC、游玩时长、音频、存档、平台、修改器、窗口焦点等）
- `native/assets/fonts/`：内嵌寒蝉圆黑体 Regular / Light 子集与 Noto Sans Symbols 2 子集（OFL-1.1），`native/tools/gen_fonts.py` 可重新生成
- `src-tauri/`：早期 Tauri 2 版源码，保留作为后端模块来源，不再是发布主线

## 主要功能

**游戏库聚合**
- 自动扫描：Steam、Epic、战网、育碧 Connect、Xbox / Game Pass
- 扫描时机：只在应用启动（或点「刷新」）时全平台扫描一次
- 扫描结果按 id 去重；支持手动添加、按文件夹批量导入、隐藏 / 删除游戏
- 启动参数支持「预设」与「启动时询问」两种模式；模拟器游戏通过「可执行文件 = 模拟器本体 + 启动参数」

**启动与平台客户端**
- 启动前检测平台客户端，未运行则先拉起，再等客户端就绪后启动游戏
- 平台游戏走平台官方启动方式，由客户端接管启动（兼容 DLC / 云存档 / 成就 / 反作弊）
- 修改器联动启动，可设启动顺序与延迟
- 游戏窗口出现后自动切到最前端，被抢走会自动拉回

**Steam 启动项双向同步**
- 管理弹窗「启动」分页的启动选项与 Steam 自带启动项互通

**DLC 管理**
- 详情页「DLC 管理」展开明细列表；按平台自动查询，DLC 资料本地缓存

**展示与自定义**
- 大屏沉浸模式 / 桌面模式双切换：桌面模式右侧为常驻嵌入式详情页，大屏模式为横向卷轴 + 四角布局详情页
- 自定义封面、大背景、徽标：本地图片或 SteamGridDB 在线选图
- 后台自动把英文游戏名换成中文，并补全缺失图片
- 游戏详情页「手柄支持」标识（完整 / 部分 / 不支持）
- 首次联网抓图后，之后所有界面全程离线
- 圆角质感封面、柔和发光选中效果、圆润字体（寒蝉圆黑体 Regular / Light，不加粗）

**音频输出通道**
- 设置里可选「默认音频输出通道」；单款游戏可指定启动音频通道，支持试听切换
- 启动游戏时自动切到指定设备，游戏退出后自动切回默认通道

**游玩时长**
- 平台数据优先：解析 Steam 累计 / 近两周时长与最后游玩时间
- 本地计时兜底：Epic / 战网 / 育碧 / Xbox 启动后监视进程，退出时按会话累加
- 首页排序：最后游玩 → 近两周最多两款 → 总时长最多两款；无记录时退化为字母序

**成就弹窗（Steam + 外部平台接口，2.1 预览版新增）**
- 启动 Steam 游戏时自动监视成就解锁；默认《魔兽世界》正式服 1:1 复刻成就提示条（310×101 框体、74×74 图标框、62×55 金翼盾牌、发光与扫光），盾牌数字 = 全球解锁百分比
- 5 种样式可选：魔兽世界（默认）/ Xbox / PlayStation / Steam / Nintendo Switch / 自动（跟随平台）；后四种移植自 Achievement Customizer 主题配色与入场动画（展开 / 下落 / 滑入 / 淡入）
- 成就自动截图（默认开启）：弹窗出现时抓取游戏画面并把弹窗合成进截图，按游戏分文件夹保存到 `图片\PC Game Master\成就截图\<游戏名>\`
- 游戏详情页新增「截图」按钮，一键打开该游戏的截图文件夹；设置页可打开截图总目录
- 只读 Steam 本地文件（`UserGameStats` / `UserGameStatsSchema` / `achievementscache`），不注入游戏、不需要 Web API Key；成就中文名、图标、解锁率均本地缓存
- 独立分层置顶窗口 + 纯软件渲染：不抢焦点、点击穿透，游戏运行 / 管家窗口最小化时照常弹
- 其他平台（Xbox / Epic / 育碧 / GOG / 战网 / EA 等）没有本地成就文件，提供本地 HTTP 接口与命令行入口推送成就，同样套用样式、自动截图与位置缩放
- 设置 →「成就弹窗」：总开关、样式、位置、缩放、自动截图开关、「预览弹窗」、「打开截图文件夹」
- 限制：Steam 解锁检测仅 Steam；独占全屏（DX9/10/11）下不显示，请用无边框全屏或窗口化；建议关闭 Steam 原生成就通知避免双弹窗

**内存优化**
- 启动游戏后自动释放内存并最小化窗口，游戏结束恢复时重新加载

**屏保**
- 空闲（默认 3 分钟，可调 1~120）后全屏遮罩轮播已安装游戏背景图，交叉淡入，任意操作立即退出
- 游戏运行中 / 窗口不可见 / 有弹窗打开时暂停计时

**游戏攻略**
- 详情页一组按钮，用中文游戏名打开外部检索：图文攻略、B 站视频攻略、豆包答疑

**存档**
- 自动探测候选存档目录（Steam 云存档 / 我的文档 / AppData / 安装目录），一键打开

**电源菜单与手柄**
- 右上角电源按钮：切换大屏 / 桌面模式、重启、关闭 PC Game Master、关机（延迟 10 秒，支持取消）
- 手柄：大屏模式下方向键 / 摇杆选游戏，A 启动，B 返回，X 管理，Y 设置，LB / RB 切换平台，Start 刷新
- 桌面模式以键鼠为主，手柄按 Select 调出电源菜单，默认选中「切换大屏模式」，按 A 即可切入大屏模式

## 成就弹窗（预览版新增）

2.1 预览版起：**从 PC Game Master 启动 Steam 游戏**（且 Steam 已登录、游戏已运行过）后，解锁成就时会在屏幕角落弹出成就提示条。

- **样式**：设置 →「成就弹窗」→ 弹窗样式，可选 魔兽世界（默认，正式服 1:1 复刻）/ Xbox / PlayStation / Steam / Nintendo Switch / 自动（按平台自动选择：Steam→Steam、Xbox→Xbox、PlayStation→PlayStation、Nintendo→Nintendo，其余平台用 Xbox 风格）。Xbox 展开、PlayStation 下落回弹、Steam 滑入、Nintendo 淡入四种入场动画。
- **自动截图（默认开启）**：设置 →「成就弹窗」勾选「成就弹窗时自动截图」。弹窗出现时抓取所在显示器的游戏画面，在动画最佳帧（约 0.55s，含发光与扫光）把弹窗合成进去，保存为 PNG：
  `图片\PC Game Master\成就截图\<游戏名>\<YYYYMMDD-HHMMSS>_<成就名>.png`
  弹窗动画结束后仍在后台保存，不影响游戏帧率；同时只弹多个成就时逐条保存。游戏详情页的「截图」按钮会直接打开该游戏的截图文件夹（没有则自动创建），设置页的「打开截图文件夹」打开总目录。独占全屏独占输出（Flip 独占）画面抓不到时，截图会是黑屏，请用无边框全屏 / 窗口化。
- **数据从哪来（Steam）**：只读 Steam 本地文件 —— 解锁时间读 `appcache/stats/UserGameStats_<账号ID>_<appid>.bin`，成就中文名/图标读 `UserGameStatsSchema_<appid>.bin`，图标优先取 `appcache/achievementscache/<appid>/`，缺失时从 Steam CDN 下载并缓存；全球解锁百分比来自 Steam 公开接口 `GetGlobalAchievementPercentagesForApp/v2` 并缓存 12 小时。不注入游戏进程，不需要 API Key。
- **为什么第一次进游戏没弹旧的成就**：启动游戏瞬间会把当时的已解锁列表记为基线，只有之后新解锁的才弹。
- **其他平台（Xbox / Epic / 育碧 / GOG / 战网 / EA 等）**：这些平台的成就数据保存在各自服务器，本机没有可读的成就文件，无法像 Steam 一样直接读取。为此提供了本地接口，可由脚本、平台通知工具或后续插件把成就推给本工具，弹出时同样套用当前样式、位置、缩放与自动截图设置：
  - HTTP：`POST http://127.0.0.1:39517/achievement`（被占用时端口顺延到 39518–39528；只监听本机回环地址，不对外网开放）
  - 命令行：`pc-game-master.exe --ach-toast --platform epic --title "成就名称" --desc "描述" --game "游戏名" --percent 10 --style xbox`（管家未运行时也会独立弹一次后退出）
  - 请求字段：

    | 字段 | 说明 |
    |---|---|
    | `title` | 成就名称（必填） |
    | `platform` | `steam` / `epic` / `xbox` / `ubisoft` / `battlenet` / `gog` / `ea` / `playstation` / `nintendo`，决定默认小标题（如 `EPIC GAMES 成就解锁`）与自动模式样式 |
    | `desc` | 成就描述（非魔兽样式显示） |
    | `game` | 游戏名，决定截图文件夹名 |
    | `percent` | 全球解锁率（数字，0–100） |
    | `icon` | 本地图标图片路径（可选） |
    | `style` | 覆盖样式：`wow` / `xbox` / `playstation` / `steam` / `nintendo` / `auto` |
    | `label` / `position` / `scale` / `screenshot` | 可选：小标题、弹窗位置、缩放、是否截图 |
- **需要关闭 Steam 原生成就通知**：Steam → 设置 → 通知 → 关闭成就通知，否则会和 Steam 原生弹窗同时出现（原生提示音也会一起关掉）。
- **独占全屏看不到弹窗**：弹窗是独立置顶窗口，独占全屏（DX9/10/11）游戏画面下不会显示；把游戏设为「无边框全屏」或「窗口化」即可，桌面模式与 Big Picture 窗口都能覆盖。
- **无图 / 无百分比**：没有图标的成就显示主题色五角星徽记（魔兽样式为金色奖章）；没有全球解锁率时魔兽样式盾牌显示 `--`，其他样式不显示百分比胶囊。
- **已知限制（预览版）**：Steam 解锁依赖客户端及时写入本地统计文件，若发现弹窗延迟明显请带日志反馈；非 Steam 平台需要自行接入推送；进度型提示（`IndicateAchievementProgress`）未实现。
- **贴图版权**：魔兽样式内嵌的 5 张《魔兽世界》正式服贴图版权归暴雪娱乐所有，仅用于个人学习与自用主题；Xbox / PlayStation / Steam / Nintendo 风格配色与入场动画思路移植自 Achievement Customizer（BSD-3-Clause，© bloodshine），代码为独立实现。代码部分为 MIT 协议。

## 用户数据位置

```
%APPDATA%\PC Game Master\
├─ config.json     设置（含默认音频通道）、游戏配置（含按游戏音频通道）、信息库、
│                  本地游玩时长（playtime）、隐藏列表
├─ assets\<游戏id>\  缓存的封面 / 背景 / 徽标
├─ achievement_cache\  成就图标与全球解锁率缓存（<appid>_global.json、icons\）
├─ backgrounds\  images\
└─ logs\pc-game-master.log   诊断日志（会话开始/结束原因、音频切换与守护动作）
```

成就自动截图保存在系统「图片」目录下（不占用 AppData）：

```
<图片>\PC Game Master\成就截图\<游戏名>\<YYYYMMDD-HHMMSS>_<成就名>.png
```

## 许可证

- 代码：[MIT](LICENSE) © 2026 (GH Wang)
- 成就弹窗贴图：© Blizzard Entertainment（仅限个人学习自用，随仓库内说明保留）
- Xbox / PlayStation / Steam / Nintendo 风格：配色与入场动画思路移植自 [Achievement Customizer](https://github.com/AG69075/SteamOS-plugin-achievements-customizer)（BSD-3-Clause，© bloodshine），代码为独立实现
- 字体：运行时读取系统字体（楷体 / Palatino Linotype / 微软雅黑 / Segoe UI），不内嵌字体文件
