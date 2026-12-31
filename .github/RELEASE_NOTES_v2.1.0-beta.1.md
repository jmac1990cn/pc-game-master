# PC Game Master v2.1.0-beta.1（预览版）

首个预览版：新增 **魔兽风 Steam 成就弹窗**。启动 Steam 游戏后，解锁成就时会在屏幕角落弹出《魔兽世界》正式服风格的成就提示条 —— 310×101 原版框体、74×74 图标框、62×55 金翼盾牌、发光与扫光动画；盾牌里的数字是该成就的**全球解锁百分比**。

> 预览版说明：核心功能已完成并通过离线渲染校验；**解锁写入时延、真实解锁触发**还需要你在自己的游戏里实测确认。遇到问题欢迎反馈。

## 新增：魔兽风成就弹窗

- **解锁检测（只读本地文件，不注入游戏、不需要 API Key）**
  - 读取 Steam 的 `appcache/stats/UserGameStats_<账号ID>_<appid>.bin`（Valve 二进制 KeyValues，`cache/<分组>/AchievementTimes/<位>` 记录解锁时间）。
  - 从 `UserGameStatsSchema_<appid>.bin` 解析成就的中文名（`schinese` 优先，回退 `tchinese` / `english`）与图标文件名。
  - 图标优先用 Steam 本地缓存 `appcache/achievementscache/<appid>/<icon>`，缺失时从 Steam CDN 下载一次并缓存到 `%APPDATA%\PC Game Master\achievement_cache\icons\`。
  - 全球解锁百分比来自 Steam 公开接口 `GetGlobalAchievementPercentagesForApp/v2`，按游戏缓存到 `%APPDATA%\PC Game Master\achievement_cache\<appid>_global.json`（12 小时内直接读缓存，断网时沿用旧缓存）。
  - 启动游戏时先记录当时的已解锁列表作为基线，之后每 350ms 轮询差异，只对新解锁弹窗；解锁时间早于基线的不弹。
- **显示（独立 Win32 分层窗口 + 软件渲染）**
  - 单独线程创建 `WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT` 弹窗，用 `UpdateLayeredWindow` 提交预乘 RGBA 位图：不抢焦点、点击穿透、不占任务栏；与管家主窗口最小化 / 内存回收无关，游戏运行中照常弹。
  - 纯软件光栅（自研合成器 + `fontdue` 字形光栅），不引入 WebView2 / 额外运行时；弹窗线程空闲时只占极少 CPU。
  - 视觉：按官方正式服图集 1:1 复刻 —— 图标 52×52 放在 (14, 26.5)，图标框 74×74 压在图标上层（官方 OVERLAY 层级），盾牌 62×55 在 (236, 21)，发光 400×171 居中，扫光 67×85 从左向右移动 240px。
  - 文字：小标题「获得成就」深色楷体；成就名 15px 楷体居中、最多两行、超出以省略号截断（对应官方 `maxLines=2`）；盾牌数字用 Palatino Linotype 粗体金色（`<10%` 保留一位小数，其余取整，与 Decky 插件版 `formatPercent` 一致），无百分比时显示 `--`。
  - 动画时序照搬官方：0.2s 淡入 → 4.05s 停留 → 1.5s 淡出；发光 0.76s（峰值强度 0.6）；扫光 0.85s（0.2s 起播）。
  - 无图成就显示深色底 + 金色五角星奖章；多个成就同时解锁时排队依次弹（最多保留 3 条待播）。
  - 自动按系统 DPI 缩放（96 DPI 为 1.0 倍），再乘以用户设置的缩放比例；弹窗位置跟随前台游戏窗口所在显示器的工作区。
- **设置**
  - 设置 → 「成就弹窗」分页：总开关（默认开启）、弹窗位置（右下角 / 底部居中 / 右上角 / 左上角）、弹窗缩放（0.6–2.0）、「预览弹窗」按钮（无需启动游戏即可看完整动画）。
  - 面板会显示检测到的 Steam 路径与当前账号，并列出数据来源与注意事项。
  - 配置写入 `config.json` 的 `settings.achievementToast` / `achievementToastPosition` / `achievementToastScale`，旧版配置直接兼容。

## 使用前须知

- 仅对 **Steam 平台**游戏生效；Epic / 战网 / 育碧 / Xbox / 手动添加的游戏不会弹。
- 为避免同时出现两个成就弹窗，请在 **Steam → 设置 → 通知** 中关闭 Steam 原生成就通知（原生提示音也会随之关闭）。
- 弹窗是独立置顶窗口，**独占全屏（DX9/10/11）** 的游戏画面下不会显示；请把游戏设为「无边框全屏」或「窗口化」，桌面模式与 Big Picture 大屏窗口均可覆盖。
- 独占全屏的游戏（尤其是 DX9/10/11 老游戏）如需弹窗，请改无边框窗口；DX12 非独占全屏一般可以直接显示。
- 解锁检测依赖 Steam 客户端把成就写入本地统计文件。如果你实测发现解锁后很久才弹（或退出游戏才弹），请把 `%APPDATA%\PC Game Master\logs\pc-game-master.log` 里 `ach` 标签的日志发来，我再补 `querycache` 兜底数据源。

## 其他

- 版本号更新为 `2.1.0-beta.1`；配置目录与 2.0.2 完全兼容，可直接覆盖旧版 exe。
- 新增依赖：`fontdue 0.9`（字体光栅）；其余功能、界面与 v2.0.2 一致。

## 下载

- `pc-game-master.exe`：Windows 10 / 11 x64 单文件，免安装。

## 从源码构建

```bash
cd native
cargo build --release
# 产物：native/target/release/pc-game-master.exe
```
