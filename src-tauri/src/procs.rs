//! 进程枚举：一次 Toolhelp 快照即可同时拿到进程名与完整 exe 路径。
//!
//! 替代原版两处外部依赖：
//!   - platform.js 每次 `tasklist /NH /FO CSV` 抓进程名（现在直接读内核快照，无子进程）
//!   - launcher.js 用 PowerShell + WMI 导出进程清单再按 PID 杀修改器（现在进程内完成，
//!     全程 UTF-16 原生字符串，中文路径/中文进程名零失真）

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProcessEntry {
    pub pid: u32,
    /// 父进程 PID（Toolhelp 快照自带，用于进程树统计）
    pub parent_pid: u32,
    /// 进程可执行文件名（如 `steam.exe`），保持快照里的原始大小写
    pub name: String,
    /// 完整 exe 路径（仅在 with_path=true 时尽力获取；受保护进程拿不到则为 None）
    pub exe_path: Option<String>,
}

#[cfg(windows)]
mod imp {
    use super::ProcessEntry;
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    fn wide_to_string(buf: &[u16]) -> String {
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..end])
    }

    unsafe fn query_image_path(pid: u32) -> Option<String> {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return None;
        }
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut len);
        CloseHandle(h);
        if ok == 0 || len == 0 {
            return None;
        }
        Some(String::from_utf16_lossy(&buf[..len as usize]))
    }

    pub fn list_processes(with_path: bool) -> Vec<ProcessEntry> {
        let mut out: Vec<ProcessEntry> = Vec::new();
        unsafe {
            let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if snap == INVALID_HANDLE_VALUE || snap.is_null() {
                return out;
            }
            let mut pe: PROCESSENTRY32W = std::mem::zeroed();
            pe.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
            if Process32FirstW(snap, &mut pe) != 0 {
                loop {
                    let pid = pe.th32ProcessID;
                    let name = wide_to_string(&pe.szExeFile);
                    let exe_path = if with_path { query_image_path(pid) } else { None };
                    out.push(ProcessEntry { pid, parent_pid: pe.th32ParentProcessID, name, exe_path });
                    if Process32NextW(snap, &mut pe) == 0 {
                        break;
                    }
                }
            }
            CloseHandle(snap);
        }
        out
    }
    use windows_sys::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows_sys::Win32::System::Threading::PROCESS_VM_READ;

    fn working_set_bytes(pid: u32) -> Option<u64> {
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ, 0, pid);
            if h.is_null() {
                return None;
            }
            let mut pmc: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
            pmc.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
            let ok = GetProcessMemoryInfo(h, &mut pmc, pmc.cb);
            CloseHandle(h);
            if ok == 0 {
                None
            } else {
                Some(pmc.WorkingSetSize as u64)
            }
        }
    }

    /// 统计本进程 + 其所有后代进程（WebView2 渲染/GPU 子进程）的工作集（MB）。
    /// 返回 (mainMB, rendererMB, gpuMB, totalMB)；GPU 子进程未单独区分，统一并入 rendererMB。
    pub fn memory_info(root_pid: u32) -> (u32, u32, u32, u32) {
        let list = list_processes(false);
        let mut children: std::collections::HashMap<u32, Vec<u32>> = std::collections::HashMap::new();
        for p in &list {
            children.entry(p.parent_pid).or_default().push(p.pid);
        }
        let mut stack: Vec<u32> = children.get(&root_pid).cloned().unwrap_or_default();
        let mut seen: std::collections::HashSet<u32> = std::collections::HashSet::new();
        seen.insert(root_pid);
        let mut descendants_bytes: u64 = 0;
        while let Some(pid) = stack.pop() {
            if !seen.insert(pid) {
                continue;
            }
            if let Some(b) = working_set_bytes(pid) {
                descendants_bytes += b;
            }
            if let Some(kids) = children.get(&pid) {
                stack.extend(kids.iter().copied());
            }
        }
        let main_bytes = working_set_bytes(root_pid).unwrap_or(0);
        let to_mb = |b: u64| ((b as f64) / 1_048_576.0).round() as u32;
        let main_mb = to_mb(main_bytes);
        let renderer_mb = to_mb(descendants_bytes);
        let gpu_mb = 0u32;
        (main_mb, renderer_mb, gpu_mb, main_mb + renderer_mb + gpu_mb)
    }
}

#[cfg(not(windows))]
mod imp {
    use super::ProcessEntry;

    pub fn list_processes(_with_path: bool) -> Vec<ProcessEntry> {
        Vec::new()
    }

    pub fn memory_info(_root_pid: u32) -> (u32, u32, u32, u32) {
        (0, 0, 0, 0)
    }
}

pub use imp::memory_info;
pub use imp::list_processes;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_contains_current_process() {
        let list = list_processes(true);
        if !cfg!(windows) {
            return;
        }
        assert!(!list.is_empty(), "Toolhelp 快照不应为空");
        let me = std::process::id();
        let mine = list.iter().find(|p| p.pid == me).expect("快照里应能找到当前进程");
        let exe = std::env::current_exe().unwrap();
        let exe_name = exe.file_name().unwrap().to_string_lossy().to_lowercase();
        assert_eq!(mine.name.to_lowercase(), exe_name);
        let got = mine.exe_path.as_deref().unwrap_or("").to_lowercase();
        assert_eq!(got, exe.to_string_lossy().to_lowercase(), "当前进程应能拿到完整 exe 路径");
        assert!(mine.parent_pid != 0 || mine.pid == 0, "父进程 PID 应可读取");
    }

    #[test]
    fn memory_info_reports_self() {
        if !cfg!(windows) {
            return;
        }
        let (main_mb, _renderer_mb, gpu_mb, total_mb) = memory_info(std::process::id());
        assert!(main_mb > 0, "当前进程工作集应大于 0MB");
        assert_eq!(gpu_mb, 0);
        assert!(total_mb >= main_mb);
    }
}
