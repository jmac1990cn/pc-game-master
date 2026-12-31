# PC Game Master v2.1.0-beta.2（预览版）

在 `2.1.0-beta.1` 的魔兽风 Steam 成就弹窗基础上，这一版新增：**成就自动截图**、**Xbox / PlayStation / Steam / Nintendo 四种平台风格**、**其他平台推送接口**，以及游戏详情页的**截图文件夹快捷入口**。

> 预览版说明：核心功能已完成并通过单元测试与离线渲染校验；真实游戏里的解锁触发、截图效果还需要你实测确认。遇到问题请带 `%APPDATA%\PC Game Master\logs\pc-game-master.log` 里的 `ach` / `shot` 日志反馈。

## 新增功能

### 1. 成就自动截图（设置 →「成就弹窗」可开关，默认开启）

- 成就弹窗出现瞬间抓取弹窗所在显示器的游戏画面，在动画最佳帧（约 0.55s，发光与扫光都在）把弹窗合成进截图，保存为 PNG。
- 按游戏分文件夹保存，路径独立于配置目录：
  `图片\PC Game Master\成就截图\<游戏名>\<YYYYMMDD-HHMMSS>_<成就名>.png`
- 保存动作在后台线程执行，不阻塞弹窗动画；连续多个成就逐条保存，重名自动追加 `_2`、`_3`。
- 设置页新增「打开截图文件夹」按钮；**游戏详情页按钮行新增「截图」**，点击直接打开该游戏的截图文件夹（没有则自动创建）。
- 截图失败（如独占全屏抓不到画面）不会影响弹窗本身，失败原因会记入 `shot` 日志。

### 2. 更多平台：Xbox / Epic / 育碧 / GOG / 战网 / EA 等

这些平台的成就数据保存在各自服务器上，本机没有可读的本地成就文件，因此无法像 Steam 一样直接读取。本版提供**本地成就推送接口**，由外部脚本 / 工具把成就推给 PC Game Master，弹出效果与 Steam 成就完全一致（同样套用样式、位置、缩放与自动截图设置）：

- HTTP 接口：`POST http://127.0.0.1:39517/achievement`（被占用时自动顺延到 39518–39528；只监听 `127.0.0.1`，不对外网开放）
- 命令行入口（管家未运行时也会独立弹一次后退出）：

```bash
pc-game-master.exe --ach-toast --platform epic --title "成就名称" --desc "成就描述" ^
  --game "游戏名" --percent 10 --style xbox
```

- 请求字段（JSON）：

| 字段 | 说明 |
|---|---|
| `title` | 成就名称（必填） |
| `platform` | `steam` / `epic` / `xbox` / `ubisoft` / `battlenet` / `gog` / `ea` / `playstation` / `nintendo`，决定默认小标题（如 `EPIC GAMES 成就解锁`）与自动模式样式 |
| `desc` | 成就描述（非魔兽样式显示） |
| `game` | 游戏名，决定截图文件夹名 |
| `percent` | 全球解锁率（数字 0–100） |
| `icon` | 本地图标图片路径（可选） |
| `style` | 覆盖样式：`wow` / `xbox` / `playstation` / `steam` / `nintendo` / `auto` |
| `label` / `position` / `scale` / `screenshot` | 可选：小标题、弹窗位置、缩放、是否自动截图 |

示例：

```bash
curl -X POST http://127.0.0.1:39517/achievement -H "Content-Type: application/json" ^
  -d "{\"platform\":\"epic\",\"title\":\"首次通关\",\"desc\":\"完成主线剧情\",\"game\":\"示例游戏\",\"percent\":12.5,\"style\":\"xbox\"}"
```

### 3. 五种弹窗样式（含入场动画）

设置 →「成就弹窗」→ 弹窗样式：

- **魔兽世界（默认）**：正式服 1:1 复刻（310×101 框体、74×74 图标框、62×55 金翼盾牌、发光与扫光），盾牌数字为全球解锁百分比。
- **Xbox**：绿色渐变卡片、圆形图标 + 主题色描边、展开（Unfold）入场。
- **PlayStation**：深蓝渐变卡片、圆形图标、下落回弹（Drop）入场。
- **Steam**：深色纯色卡片、圆角矩形图标、滑入（Slide）入场、无外发光。
- **Nintendo Switch**：红色渐变卡片、大圆角、淡入（Fade）入场。
- **自动（跟随平台）**：Steam→Steam、Xbox→Xbox、PlayStation→PlayStation、Nintendo→Nintendo，其余平台用 Xbox 风格。

后四种的配色、圆角、图标形状 / 描边、字体层级与入场动画移植自 Decky 插件 Achievement Customizer（BSD-3-Clause，© bloodshine），渲染为纯 Rust 软件光栅独立实现；预览图见仓库 `docs/styles-preview.png`。

### 4. 游戏详情页「截图」快捷入口

- 游戏详情页操作按钮行：`启动游戏` `管理` `存档` `目录` **`截图`** `隐藏`（手动添加的游戏还有 `移除`）。
- 点击打开（必要时创建）该游戏的成就截图文件夹 `图片\PC Game Master\成就截图\<游戏名>\`。

## 兼容与修复

- 版本号 `2.1.0-beta.2`，配置目录、`config.json` 与 2.0.2 / 2.1.0-beta.1 完全兼容，可直接覆盖旧版 exe。
- 新增配置项：`achievementToastStyle`（默认 `wow`）、`achievementScreenshot`（默认 `true`）。
- 修复键盘 / 手柄在设置弹窗里切换分页时只循环前 5 个分页的问题（现在包含「成就弹窗」「已隐藏」共 6 页）。
- 弹窗线程在程序启动时即预热贴图与字体，避免第一次成就弹窗等待资源加载。

## 使用前须知（沿用 beta.1）

- Steam 成就检测只对 **Steam 平台**游戏生效；其他平台请使用上面的本地接口推送。
- 为避免同时出现两个成就弹窗，请在 **Steam → 设置 → 通知** 中关闭 Steam 原生成就通知。
- 弹窗是独立置顶窗口，**独占全屏（DX9/10/11）** 的游戏画面下不会显示，请把游戏设为「无边框全屏」或「窗口化」；桌面模式与 Big Picture 大屏窗口均可覆盖。独占全屏下截图也可能抓不到游戏画面。
- 需要帮助时请附上 `%APPDATA%\PC Game Master\logs\pc-game-master.log` 中带 `ach`、`shot`、`bridge` 标签的日志。

## 下载

- `pc-game-master.exe`：Windows 10 / 11 x64 单文件，免安装。

## 从源码构建

```bash
cd native
cargo build --release
# 产物：native/target/release/pc-game-master.exe
```
