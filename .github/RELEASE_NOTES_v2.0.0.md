# PC Game Master v2.0.0

## 重大更新：纯 Rust 重写，内存占用大幅降低

- **整个应用（界面 + 后端）改用 Rust 重新实现**：界面基于 `egui / eframe`（OpenGL）直接绘制，不再使用 Electron / Node.js，也不再依赖 WebView2；**单进程运行**，分发物只有一个免安装的 `pc-game-master.exe`（约 13MB）。
- **内存占用显著降低**（同一台 Windows 机器实测）：

  | 版本 | 运行方式 | 内存占用 |
  | --- | --- | --- |
  | Tauri 2 / WebView2 版（1.x） | 多进程 | 约 408 MB |
  | **v2.0.0 原生 Rust 版** | **单进程** | **启动约 78 MB，浏览详情后约 88 MB** |

- **零额外运行时依赖**：不需要 Node.js、WebView2 运行时或安装器，下载后双击即可运行（Windows 10 / 11 x64）。
- **功能完整保留**：Steam / Epic / 战网 / 育碧 Connect / Xbox 游戏扫描与启动、平台客户端自动拉起、修改器联动、Steam 启动项双向同步、DLC 管理、自定义封面 / 背景 / 徽标、SteamGridDB 在线选图、游戏名中文化、游玩时长统计、音频输出通道切换、空闲屏保、游戏攻略检索、存档目录探测、电源菜单等。
- **界面全面重绘并优化**：大屏模式 / 桌面模式双布局，桌面模式右侧为常驻嵌入式游戏详情页；圆角封面与柔和发光选中效果；自定义封面、DLC、管理弹窗等全部原生绘制；内嵌寒蝉圆黑体（幼圆风格）；支持手柄操作，桌面模式下可用手柄调出电源菜单并一键切换大屏模式。
- **数据完全兼容**：直接沿用旧版的 `%APPDATA%\PC Game Master\` 配置、游玩时长与图片缓存，无需重新配置。

## 下载

- `pc-game-master.exe`：Windows 10 / 11 x64 单文件，免安装。

## 从源码构建

```bash
cd native
cargo build --release
# 产物：native/target/release/pc-game-master.exe
```

> `src-tauri/` 下的 Tauri 2 版本源码仍然保留，纯 Rust 后端模块被 `native/` 复用；v2.0 起发布物以原生 `native/` 版为准。
