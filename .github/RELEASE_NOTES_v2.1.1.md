# PC Game Master v2.1.1

修复 **Sunshine + Moonlight 串流时，管家全屏模式在串流端白光闪烁** 的问题（本机显示正常、其他程序与游戏正常，只有管家全屏会闪）。其余功能与 v2.1.0 相同。

## 问题

- 通过 Sunshine + Moonlight 串流本机时，Sunshine 会熄灭物理显示器、创建一台虚拟显示器（Foundation Sunshine / ZakoVDD）来生成并捕获画面。
- 此时管家的大屏全屏模式在串流端会周期性出现白光闪烁；桌面窗口模式正常，本机物理屏显示正常，其他软件和游戏串流也都正常。

## 根因

- 原生版之前使用 `glow`（OpenGL）渲染。Windows 上，一个恰好铺满显示器的无边框 OpenGL 窗口会在首次交换缓冲后被显卡驱动当作「独占全屏」来呈现（绕过 DWM 合成直接送显示器），这是驱动的默认行为。
- 本机物理显示器能正常处理这条路径，所以本机看不出来；但在 Sunshine 的虚拟显示器（IddCx）上，这条绕过合成的呈现路径与桌面捕获（DXGI Desktop Duplication）配合不完整，capture 会间歇性拿到未合成 / 未完成的帧，串流端表现为白光闪烁。
- DirectX 游戏走的是 DXGI 翻转模型（同样由 DWM 合成），在虚拟显示器上捕获正常，所以其他游戏不受影响。

## 修复

- **渲染后端从 OpenGL 换成 wgpu（Windows 上使用 DXGI / DX12 翻转模型）**，与游戏走同一条呈现路径，虚拟显示器 + 桌面捕获下呈现稳定：
  - `native/Cargo.toml`：`eframe` 特性 `glow` → `wgpu`，并显式启用 `wgpu` 的 `dx12` 后端；`native/Cargo.lock` 同步（新增 wgpu / egui-wgpu 等依赖，移除 glow / glutin 等）。
  - `native/src/main.rs`：`NativeOptions` 指定 `renderer: eframe::Renderer::Wgpu`。
- **清屏色改为不透明**：`native/src/app.rs` 重写 `clear_color()`，每帧用不透明主题底色 `theme::BG` 清屏（eframe 默认是 alpha=180 的半透明深灰），避免半透明 / 透明清屏帧被采集时发灰发白。
- 其余逻辑（`padwake` 手柄唤醒、200ms 低频心跳、大屏/桌面模式切换、成就弹窗等）保持不变。

## 验证

- 本地以临时 Rust 工具链完成 `cargo check --release` 与 `cargo build --release`（wgpu 版本构建通过），并在桌面模式下实机启动确认 wgpu/DX12 初始化成功、界面与封面图片渲染正常。
- GitHub Actions（`cargo build --release --locked`）构建验证；串流场景请配合 Sunshine + Moonlight 实测确认。
