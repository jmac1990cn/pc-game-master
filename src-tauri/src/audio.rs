//! 音频输出通道管理（Windows，对应原 audio.js）。
//!
//! 原版通过 PowerShell 临时编译 C# 调 COM；这里直接用 Rust 调 COM：
//!   1) IMMDeviceEnumerator 枚举活动播放端点（eRender=0, DEVICE_STATE_ACTIVE=1），
//!      再按端点 GUID 读注册表 MMDevices\Audio\Render\<guid>\Properties 取友好名
//!   2) IPolicyConfig::SetDefaultEndpoint 一次性切多媒体/通信/控制台三个角色
//!
//! COM 接口用原始 vtable 调用（IPolicyConfig 是未公开接口，windows crate 也没有），
//! 每次调用在当前线程 CoInitializeEx(APARTMENTTHREADED) / CoUninitialize。

#![allow(dead_code)]

use serde::Serialize;
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Serialize)]
pub struct Device {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct AudioList {
    pub ok: bool,
    #[serde(rename = "default")]
    pub default_device: Option<String>,
    pub devices: Vec<Device>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SetResult {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

const CACHE_TTL: Duration = Duration::from_secs(30);

static CACHE: Mutex<Option<(Instant, AudioList)>> = Mutex::new(None);

pub fn is_supported() -> bool {
    cfg!(windows)
}

/// 从端点 ID（`{0.0.0.00000000}.{guid}`）取出最后一段 GUID（保留花括号）
pub fn endpoint_guid(id: &str) -> String {
    id.rsplit('.').next().unwrap_or(id).to_string()
}

/// 设备 ID → 显示名（用于状态提示）
pub fn label_of(device_id: &str) -> String {
    if device_id.is_empty() {
        return String::new();
    }
    if let Ok(guard) = CACHE.lock() {
        if let Some((_, data)) = guard.as_ref() {
            if let Some(hit) = data.devices.iter().find(|d| d.id == device_id) {
                return hit.name.clone();
            }
        }
    }
    device_id.to_string()
}

pub fn get_cached_default_id() -> Option<String> {
    CACHE
        .lock()
        .ok()
        .and_then(|g| g.as_ref().and_then(|(_, d)| d.default_device.clone()))
}

pub fn invalidate() {
    if let Ok(mut guard) = CACHE.lock() {
        *guard = None;
    }
}

/// 列出可用播放设备（30 秒缓存，force 绕过）
pub fn list_devices(force: bool) -> AudioList {
    if !cfg!(windows) {
        return AudioList {
            ok: false,
            default_device: None,
            devices: Vec::new(),
            error: Some("unsupported-platform".into()),
        };
    }
    let now = Instant::now();
    if !force {
        if let Ok(guard) = CACHE.lock() {
            if let Some((at, data)) = guard.as_ref() {
                if now.duration_since(*at) < CACHE_TTL {
                    return data.clone();
                }
            }
        }
    }
    let data = imp::list_devices_impl();
    if data.ok {
        if let Ok(mut guard) = CACHE.lock() {
            *guard = Some((now, data.clone()));
        }
    }
    data
}

/// 切换系统默认播放设备（三个角色一起设）
pub fn set_default(device_id: &str) -> SetResult {
    if !cfg!(windows) {
        return SetResult { ok: false, current: None, message: Some("仅支持 Windows".into()) };
    }
    if device_id.is_empty() {
        return SetResult { ok: false, current: None, message: Some("未指定音频设备".into()) };
    }
    let ok = imp::set_default_impl(device_id);
    if !ok {
        return SetResult {
            ok: false,
            current: None,
            message: Some("切换失败（设备可能已断开）".into()),
        };
    }
    invalidate();
    let d = list_devices(true);
    let current = d
        .default_device
        .clone()
        .or_else(imp::get_default_id)
        .or_else(|| Some(device_id.to_string()));
    SetResult { ok: true, current, message: None }
}

/* ----------------------------- Windows COM 实现 ----------------------------- */

#[cfg(windows)]
mod imp {
    #![allow(non_snake_case)]

    use super::{AudioList, Device};
    use std::collections::HashMap;
    use windows_sys::core::{GUID, HRESULT, IUnknown_Vtbl};
    use windows_sys::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
        COINIT_APARTMENTTHREADED,
    };

    struct ComGuard(bool);

    impl Drop for ComGuard {
        fn drop(&mut self) {
            if self.0 {
                unsafe { CoUninitialize() };
            }
        }
    }

    fn com_init() -> ComGuard {
        let hr = unsafe { CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32) };
        ComGuard(hr >= 0)
    }

    // GUID::from_u128 是 const fn
    const CLSID_MM_DEVICE_ENUMERATOR: GUID = GUID::from_u128(0xBCDE0395_E52F_467C_8E3D_C4579291692E);
    const IID_IMM_DEVICE_ENUMERATOR: GUID = GUID::from_u128(0xA95664D2_9614_4F35_A746_DE8DB63617E6);
    const IID_IMM_DEVICE_COLLECTION: GUID = GUID::from_u128(0x0BD7A1BE_7A1A_44DB_8397_CC5392387B5E);
    const IID_IMM_DEVICE: GUID = GUID::from_u128(0xD666063F_1587_4E43_81F1_B948E807363F);
    const CLSID_POLICY_CONFIG_CLIENT: GUID = GUID::from_u128(0x870AF99C_171D_4F9E_AF0D_E63DF40C2BC9);
    const IID_IPOLICY_CONFIG: GUID = GUID::from_u128(0xF8679F50_850A_41CF_9C72_430F290290C8);

    #[repr(C)]
    struct IMMDeviceEnumeratorVtbl {
        base: IUnknown_Vtbl,
        EnumAudioEndpoints:
            unsafe extern "system" fn(*mut core::ffi::c_void, i32, u32, *mut *mut core::ffi::c_void) -> HRESULT,
        GetDefaultAudioEndpoint:
            unsafe extern "system" fn(*mut core::ffi::c_void, i32, i32, *mut *mut core::ffi::c_void) -> HRESULT,
    }

    #[repr(C)]
    struct IMMDeviceCollectionVtbl {
        base: IUnknown_Vtbl,
        GetCount: unsafe extern "system" fn(*mut core::ffi::c_void, *mut i32) -> HRESULT,
        Item: unsafe extern "system" fn(*mut core::ffi::c_void, i32, *mut *mut core::ffi::c_void) -> HRESULT,
    }

    #[repr(C)]
    struct IMMDeviceVtbl {
        base: IUnknown_Vtbl,
        Activate: unsafe extern "system" fn(),
        OpenPropertyStore: unsafe extern "system" fn(),
        GetId: unsafe extern "system" fn(*mut core::ffi::c_void, *mut *mut u16) -> HRESULT,
    }

    #[repr(C)]
    struct IPolicyConfigVtbl {
        base: IUnknown_Vtbl,
        GetMixFormat: unsafe extern "system" fn(),
        GetDeviceFormat: unsafe extern "system" fn(),
        ResetDeviceFormat: unsafe extern "system" fn(),
        SetDeviceFormat: unsafe extern "system" fn(),
        GetProcessingPeriod: unsafe extern "system" fn(),
        SetProcessingPeriod: unsafe extern "system" fn(),
        GetShareMode: unsafe extern "system" fn(),
        SetShareMode: unsafe extern "system" fn(),
        GetPropertyValue: unsafe extern "system" fn(),
        SetPropertyValue: unsafe extern "system" fn(),
        SetDefaultEndpoint:
            unsafe extern "system" fn(*mut core::ffi::c_void, *const u16, i32) -> HRESULT,
        SetEndpointVisibility: unsafe extern "system" fn(),
    }

    unsafe fn release(p: *mut core::ffi::c_void) {
        if !p.is_null() {
            let vtbl = *(p as *const *const IUnknown_Vtbl);
            ((*vtbl).Release)(p);
        }
    }

    unsafe fn create_interface(clsid: &GUID, iid: &GUID) -> Option<*mut core::ffi::c_void> {
        let mut p: *mut core::ffi::c_void = std::ptr::null_mut();
        let hr = CoCreateInstance(
            clsid,
            std::ptr::null_mut(),
            CLSCTX_ALL,
            iid,
            &mut p,
        );
        if hr < 0 || p.is_null() {
            None
        } else {
            Some(p)
        }
    }

    unsafe fn take_pwstr(ptr: *mut u16) -> String {
        if ptr.is_null() {
            return String::new();
        }
        let mut len = 0usize;
        while *ptr.add(len) != 0 {
            len += 1;
        }
        let s = String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len));
        CoTaskMemFree(ptr as *const core::ffi::c_void);
        s
    }

    unsafe fn device_id(device: *mut core::ffi::c_void) -> Option<String> {
        let vtbl = *(device as *const *const IMMDeviceVtbl);
        let mut raw: *mut u16 = std::ptr::null_mut();
        let hr = ((*vtbl).GetId)(device, &mut raw);
        if hr < 0 || raw.is_null() {
            return None;
        }
        let s = take_pwstr(raw);
        if s.is_empty() {
            None
        } else {
            Some(s)
        }
    }

    pub fn get_default_id() -> Option<String> {
        let _g = com_init();
        unsafe {
            let en = create_interface(&CLSID_MM_DEVICE_ENUMERATOR, &IID_IMM_DEVICE_ENUMERATOR)?;
            let vtbl = *(en as *const *const IMMDeviceEnumeratorVtbl);
            let mut dev: *mut core::ffi::c_void = std::ptr::null_mut();
            let hr = ((*vtbl).GetDefaultAudioEndpoint)(en, 0, 1, &mut dev);
            let out = if hr >= 0 && !dev.is_null() {
                let id = device_id(dev);
                release(dev);
                id
            } else {
                None
            };
            release(en);
            out
        }
    }

    fn friendly_names() -> HashMap<String, String> {
        let mut map = HashMap::new();
        let root = "HKLM\\SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\MMDevices\\Audio\\Render";
        for guid in crate::registry::list_subkeys(root) {
            let props = format!("{}\\{}\\Properties", root, guid);
            let name = crate::registry::read_value(&props, "{a45c254e-df1c-4efd-8020-67d146a850e0},2");
            let desc = crate::registry::read_value(&props, "{b3f8fa53-0004-438e-9003-51a46e139bfc},6");
            let Some(n) = name.filter(|s| !s.is_empty()) else { continue };
            let label = match desc.filter(|d| !d.is_empty() && *d != n) {
                Some(d) => format!("{} ({})", n, d),
                None => n,
            };
            map.insert(guid, label);
        }
        map
    }

    fn list_active_ids() -> Vec<String> {
        let mut out = Vec::new();
        unsafe {
            let Some(en) = create_interface(&CLSID_MM_DEVICE_ENUMERATOR, &IID_IMM_DEVICE_ENUMERATOR) else {
                return out;
            };
            let vtbl = *(en as *const *const IMMDeviceEnumeratorVtbl);
            let mut col: *mut core::ffi::c_void = std::ptr::null_mut();
            let hr = ((*vtbl).EnumAudioEndpoints)(en, 0, 1, &mut col);
            if hr >= 0 && !col.is_null() {
                let cvtbl = *(col as *const *const IMMDeviceCollectionVtbl);
                let mut count: i32 = 0;
                if ((*cvtbl).GetCount)(col, &mut count) >= 0 {
                    for i in 0..count {
                        let mut dev: *mut core::ffi::c_void = std::ptr::null_mut();
                        if ((*cvtbl).Item)(col, i, &mut dev) >= 0 && !dev.is_null() {
                            if let Some(id) = device_id(dev) {
                                out.push(id);
                            }
                            release(dev);
                        }
                    }
                }
                release(col);
            }
            release(en);
        }
        out
    }

    pub fn list_devices_impl() -> AudioList {
        let _g = com_init();
        let default_id = get_default_id();
        let ids = list_active_ids();
        if ids.is_empty() && default_id.is_none() {
            // 无法区分「没有设备」与「COM 初始化失败」：枚举没有任何结果时仍返回 ok=false 便于界面提示
            let names = friendly_names();
            if names.is_empty() {
                return AudioList {
                    ok: false,
                    default_device: None,
                    devices: Vec::new(),
                    error: Some("enum-failed".into()),
                };
            }
        }
        let names = friendly_names();
        let devices: Vec<Device> = ids
            .into_iter()
            .map(|id| {
                let guid = super::endpoint_guid(&id);
                let name = names.get(&guid).cloned().unwrap_or_else(|| guid.clone());
                Device { id, name }
            })
            .collect();
        AudioList { ok: true, default_device: default_id, devices, error: None }
    }

    pub fn set_default_impl(device_id: &str) -> bool {
        let _g = com_init();
        unsafe {
            let Some(pc) = create_interface(&CLSID_POLICY_CONFIG_CLIENT, &IID_IPOLICY_CONFIG) else {
                return false;
            };
            let vtbl = *(pc as *const *const IPolicyConfigVtbl);
            let wide: Vec<u16> = device_id.encode_utf16().chain(std::iter::once(0)).collect();
            let mut ok = true;
            for role in 0..3 {
                let hr = ((*vtbl).SetDefaultEndpoint)(pc, wide.as_ptr(), role);
                if hr < 0 {
                    ok = false;
                }
            }
            release(pc);
            ok
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use super::AudioList;

    pub fn list_devices_impl() -> AudioList {
        AudioList { ok: false, default_device: None, devices: Vec::new(), error: Some("unsupported-platform".into()) }
    }
    pub fn get_default_id() -> Option<String> {
        None
    }
    pub fn set_default_impl(_device_id: &str) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoint_guid_extracts_last_segment() {
        assert_eq!(
            endpoint_guid("{0.0.0.00000000}.{6f3c4b1a-1111-2222-3333-444455556666}"),
            "{6f3c4b1a-1111-2222-3333-444455556666}"
        );
        assert_eq!(endpoint_guid("{abc}"), "{abc}");
        assert_eq!(endpoint_guid("plain"), "plain");
    }

    #[test]
    fn label_of_without_cache_returns_id() {
        invalidate();
        assert_eq!(label_of("dev-1"), "dev-1");
        assert_eq!(label_of(""), "");
    }

    #[test]
    fn set_default_rejects_empty() {
        let r = set_default("");
        assert!(!r.ok);
        assert_eq!(r.message.as_deref(), Some("未指定音频设备"));
    }

    #[test]
    #[ignore = "真机诊断：把当前默认设备再设为默认（无副作用，验证 IPolicyConfig::SetDefaultEndpoint 可调用）"]
    fn real_machine_audio_set_default_noop() {
        let list = list_devices(true);
        println!("ok={} default={:?}", list.ok, list.default_device);
        let Some(def) = list.default_device.clone() else {
            println!("没有默认播放设备，跳过");
            return;
        };
        let r = set_default(&def);
        println!("set_default(current) => ok={} current={:?} message={:?}", r.ok, r.current, r.message);
        assert!(r.ok, "切到当前默认设备应成功：{:?}", r.message);
        let after = list_devices(true);
        println!("after default={:?}", after.default_device);
        assert_eq!(after.default_device.as_deref(), Some(def.as_str()));
    }

    #[test]
    #[ignore = "真机诊断：枚举本机音频输出设备（只读，不切换默认设备）"]
    fn real_machine_audio_devices() {
        invalidate();
        let list = list_devices(true);
        println!("ok={} default={:?} count={}", list.ok, list.default_device, list.devices.len());
        for d in &list.devices {
            println!("  {} -> {}", d.id, d.name);
        }
    }
}
