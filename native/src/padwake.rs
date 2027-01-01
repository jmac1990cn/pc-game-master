//! 手柄输入唤醒线程（解决串流时全屏画面闪烁）。
//!
//! 背景：手柄原始输入由 gilrs 的后台线程（Windows 上是 WGI，约 8ms 采样一次）放进通道，
//! 但界面只有跑到 `App::update` 帧时才会去取这些事件。之前的做法是检测到手柄存在就让
//! egui 持续 `request_repaint_after(16ms)`（60fps 重绘）来降低输入延迟。
//! 而 Sunshine / Moonlight 这类桌面串流会在本机虚拟出一个 Xbox 手柄（ViGEm），
//! 于是只要在串流，全屏窗口就会永远以 60fps 提交帧，与桌面捕获（DXGI Desktop Duplication）
//! 互相抢帧，造成本机全屏画面不停闪烁。
//!
//! 方案：起一个极轻的后台线程只轮询 XInput 的包序号（不渲染、不碰 UI）。
//! 空闲时界面完全可以休眠；只有状态变化时才唤醒 egui 重绘，并在变化后维持一小段
//! 唤醒窗口（160ms）确保 gilrs 的 WGI 事件被界面取走，输入延迟依旧很低。

#[cfg(windows)]
pub fn spawn(ctx: egui::Context, paused: std::sync::Arc<std::sync::atomic::AtomicBool>) {
    use std::sync::atomic::Ordering;
    use std::time::{Duration, Instant};
    use windows_sys::Win32::Foundation::HMODULE;
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

    /// XINPUT_GAMEPAD
    #[repr(C)]
    #[allow(dead_code)]
    struct XInputGamepad {
        buttons: u16,
        left_trigger: u8,
        right_trigger: u8,
        thumb_lx: i16,
        thumb_ly: i16,
        thumb_rx: i16,
        thumb_ry: i16,
    }

    /// XINPUT_STATE
    #[repr(C)]
    struct XInputState {
        packet_number: u32,
        gamepad: XInputGamepad,
    }

    type XInputGetStateFn = unsafe extern "system" fn(u32, *mut XInputState) -> u32;

    let get_state: XInputGetStateFn = unsafe {
        // Win8+ 自带 xinput1_4.dll；旧系统退回 1_3 / 9_1_0
        let mut h: HMODULE = std::ptr::null_mut();
        for dll in ["xinput1_4.dll\0", "xinput1_3.dll\0", "xinput9_1_0.dll\0"] {
            let name: Vec<u16> = dll.encode_utf16().collect();
            h = LoadLibraryW(name.as_ptr());
            if !h.is_null() {
                break;
            }
        }
        if h.is_null() {
            return;
        }
        let Some(proc) = GetProcAddress(h, b"XInputGetState\0".as_ptr()) else {
            return;
        };
        // FARPROC（无参函数指针）→ 真实签名，函数指针之间 transmute
        std::mem::transmute::<_, XInputGetStateFn>(proc)
    };

    let _ = std::thread::Builder::new().name("pad-waker".into()).spawn(move || {
        // 每个槽位的上一次包序号；u32::MAX 表示未连接
        let mut prev = [u32::MAX; 4];
        let mut keep_awake_until: Option<Instant> = None;
        loop {
            // 挂起（窗口最小化 / 游戏运行）期间不轮询、不唤醒重绘
            if paused.load(Ordering::Relaxed) {
                keep_awake_until = None;
                std::thread::sleep(Duration::from_millis(100));
                continue;
            }
            let now = Instant::now();
            let mut changed = false;
            for i in 0..4u32 {
                let mut st = XInputState {
                    packet_number: 0,
                    gamepad: XInputGamepad {
                        buttons: 0,
                        left_trigger: 0,
                        right_trigger: 0,
                        thumb_lx: 0,
                        thumb_ly: 0,
                        thumb_rx: 0,
                        thumb_ry: 0,
                    },
                };
                let cur = unsafe {
                    if get_state(i, &mut st) == 0 {
                        st.packet_number
                    } else {
                        u32::MAX
                    }
                };
                if cur != prev[i as usize] {
                    prev[i as usize] = cur;
                    changed = true;
                }
            }
            if changed {
                keep_awake_until = Some(now + Duration::from_millis(160));
            }
            if let Some(until) = keep_awake_until {
                if now < until {
                    ctx.request_repaint();
                } else {
                    keep_awake_until = None;
                }
            }
            std::thread::sleep(Duration::from_millis(8));
        }
    });
}

#[cfg(not(windows))]
pub fn spawn(_ctx: egui::Context, _paused: std::sync::Arc<std::sync::atomic::AtomicBool>) {}
