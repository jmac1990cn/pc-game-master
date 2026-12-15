# PC Game Master v2.0.1

## 修复：为程序补上图标

- **修复下载的 `pc-game-master.exe` 在资源管理器、桌面快捷方式和任务栏中显示默认空白图标的问题**。
- 现在把图标（`icon.ico`）与版本信息（`VERSIONINFO`）直接嵌入可执行文件资源：窗口图标、任务栏图标与 exe 文件图标保持一致。
- 在「文件属性 → 详细信息」中可看到产品名 `PC Game Master`、文件版本 / 产品版本 `2.0.1.0`。
- 其余功能、界面与 v2.0.0 完全一致，直接覆盖旧版 exe 即可；配置与缓存仍位于 `%APPDATA%\PC Game Master\`。

## 下载

- `pc-game-master.exe`：Windows 10 / 11 x64 单文件，免安装，约 13 MB。

## 从源码构建

```bash
cd native
cargo build --release
# 产物：native/target/release/pc-game-master.exe
```
