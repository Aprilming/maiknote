/// 开机自启管理
///
/// macOS 13+: 使用 SMAppService API，在系统设置 > 登录项中可见
/// 回退方案: LaunchAgent plist（仅兼容旧版 macOS，用 open 命令启动避免终端弹出）

use std::path::PathBuf;
use std::fs;

const APP_NAME: &str = "MaikNote";
const LAUNCH_ARG: &str = "--flag1";

// ====== macOS SMAppService (macOS 13+) ======

#[cfg(target_os = "macos")]
mod apple {
    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, AnyClass};
    use objc2::msg_send;
    use std::ffi::CStr;

    fn sm_class() -> Option<&'static AnyClass> {
        let name = CStr::from_bytes_with_nul(b"SMAppService\0").ok()?;
        AnyClass::get(name)
    }

    #[link(name = "ServiceManagement", kind = "framework")]
    extern "C" {}

    /// SMAppService 是否可用（macOS 13+）
    pub fn is_available() -> bool {
        sm_class().is_some()
    }

    /// 通过 SMAppService 注册登录项
    pub fn enable() -> Result<(), String> {
        unsafe {
            let cls = sm_class().ok_or_else(|| "SMAppService 不可用".to_string())?;
            let service: Retained<AnyObject> = msg_send![cls, mainAppService];
            let mut error: *mut AnyObject = std::ptr::null_mut();
            let ok: bool = msg_send![&*service, registerAndReturnError: &mut error];
            if ok { Ok(()) } else { Err("SMAppService 注册失败".to_string()) }
        }
    }

    /// 通过 SMAppService 注销登录项
    pub fn disable() -> Result<(), String> {
        unsafe {
            let cls = sm_class().ok_or_else(|| "SMAppService 不可用".to_string())?;
            let service: Retained<AnyObject> = msg_send![cls, mainAppService];
            let mut error: *mut AnyObject = std::ptr::null_mut();
            let ok: bool = msg_send![&*service, unregisterAndReturnError: &mut error];
            if ok { Ok(()) } else { Err("SMAppService 注销失败".to_string()) }
        }
    }

    /// 检查 SMAppService 登录项是否已注册
    pub fn is_enrolled() -> Result<bool, String> {
        unsafe {
            let cls = sm_class().ok_or_else(|| "SMAppService 不可用".to_string())?;
            let service: Retained<AnyObject> = msg_send![cls, mainAppService];
            let status: i64 = msg_send![&*service, status];
            // SMAppServiceStatusEnrolled = 1
            Ok(status == 1)
        }
    }

    /// 检测本次启动是否由 macOS 登录项触发（SMAppService / 系统设置 → 登录项）。
    ///
    /// 注意：**绝对不能**用 `getppid() == 1` 判断——macOS 上从 Finder / 应用程序 / Spotlight /
    /// 启动台手动打开的所有 `.app` 父进程都是 `launchd`（PID 1），那样会把每一次正常打开都
    /// 误判成开机自启。
    ///
    /// 正确方式是在 `applicationDidFinishLaunching:`（即 Tauri 的 `RunEvent::Ready`）里检查
    /// 当前 AppleEvent：`kAEOpenApplication ('oapp')` 的 `keyAEPropData ('prdt')` 参数是否为
    /// `keyAELaunchedAsLogInItem ('lgit')`。
    pub fn is_launched_as_login_item() -> bool {
        const K_AE_OPEN_APPLICATION: u32 = u32::from_be_bytes(*b"oapp");
        const KEY_AE_PROP_DATA: u32 = u32::from_be_bytes(*b"prdt");
        const KEY_AE_LAUNCHED_AS_LOGIN_ITEM: u32 = u32::from_be_bytes(*b"lgit");

        unsafe {
            let Ok(cls_name) = CStr::from_bytes_with_nul(b"NSAppleEventManager\0") else {
                return false;
            };
            let Some(cls) = AnyClass::get(cls_name) else {
                return false;
            };
            let manager: *mut AnyObject = msg_send![cls, sharedAppleEventManager];
            if manager.is_null() {
                return false;
            }
            let event: *mut AnyObject = msg_send![manager, currentAppleEvent];
            if event.is_null() {
                return false;
            }
            let event_id: u32 = msg_send![event, eventID];
            if event_id != K_AE_OPEN_APPLICATION {
                return false;
            }
            let prop: *mut AnyObject = msg_send![event, paramDescriptorForKeyword: KEY_AE_PROP_DATA];
            if prop.is_null() {
                return false;
            }
            let code: u32 = msg_send![prop, enumCodeValue];
            code == KEY_AE_LAUNCHED_AS_LOGIN_ITEM
        }
    }
}

#[cfg(not(target_os = "macos"))]
mod apple {
    pub fn is_available() -> bool { false }
    pub fn enable() -> Result<(), String> { Err("不支持".to_string()) }
    pub fn disable() -> Result<(), String> { Err("不支持".to_string()) }
    pub fn is_enrolled() -> Result<bool, String> { Ok(false) }
    pub fn is_launched_as_login_item() -> bool { false }
}

// ====== 回退方案: LaunchAgent plist ======

fn plist_path() -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
    PathBuf::from(home)
        .join("Library/LaunchAgents")
        .join(format!("{}.plist", APP_NAME))
}

/// 尝试从当前可执行路径向上找到 .app bundle
/// 路径模式: MaikNote.app/Contents/MacOS/maiknote
fn find_app_bundle() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let mut path = exe.as_path();
    for _ in 0..3 {
        path = path.parent()?;
    }
    if path.extension().map_or(false, |ext| ext == "app") && path.exists() {
        Some(path.to_path_buf())
    } else {
        None
    }
}

fn enable_plist() -> Result<(), String> {
    let app_bundle = find_app_bundle()
        .ok_or_else(|| "未找到 .app bundle（可能在开发模式下运行）".to_string())?;

    let plist = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>{app}</string>
    <key>ProgramArguments</key>
    <array>
        <string>/usr/bin/open</string>
        <string>-a</string>
        <string>{bundle}</string>
        <string>--args</string>
        <string>{arg}</string>
    </array>
    <key>RunAtLoad</key>
    <true/>
    <key>LimitLoadToSessionType</key>
    <string>Aqua</string>
</dict>
</plist>"#,
        app = APP_NAME,
        bundle = app_bundle.to_string_lossy(),
        arg = LAUNCH_ARG
    );

    let path = plist_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("创建 LaunchAgents 目录失败: {}", e))?;
    }
    fs::write(&path, plist)
        .map_err(|e| format!("写入 plist 失败: {}", e))?;

    #[cfg(target_os = "macos")]
    {
        let uid = unsafe { libc::getuid() };
        let p = path.to_string_lossy();
        let _ = std::process::Command::new("launchctl")
            .args(["bootstrap", &format!("gui/{}", uid), &p])
            .output();
    }

    Ok(())
}

fn disable_plist() -> Result<(), String> {
    let path = plist_path();
    if path.exists() {
        #[cfg(target_os = "macos")]
        {
            let uid = unsafe { libc::getuid() };
            let p = path.to_string_lossy();
            let _ = std::process::Command::new("launchctl")
                .args(["bootout", &format!("gui/{}", uid), &p])
                .output();
        }
        fs::remove_file(&path)
            .map_err(|e| format!("删除 plist 失败: {}", e))?;
    }
    Ok(())
}

fn is_plist_enabled() -> bool {
    plist_path().exists()
}

// ====== 对外 API ======

/// 启用开机自启
///
/// macOS 13+ 使用 SMAppService（系统设置 > 登录项可见）
/// 旧版 macOS 使用 LaunchAgent plist 回退
pub fn enable() -> Result<(), String> {
    // 先清理可能遗留的 plist，避免双重启动
    let _ = disable_plist();

    if apple::is_available() {
        // 检查是否已注册，避免重复注册导致状态异常
        if apple::is_enrolled().unwrap_or(false) {
            return Ok(());
        }
        return apple::enable();
    }
    enable_plist()
}

/// 禁用开机自启
pub fn disable() -> Result<(), String> {
    if apple::is_available() {
        let _ = apple::disable();
    }
    disable_plist()
}

/// 检查开机自启是否已启用
pub fn is_enabled() -> bool {
    if apple::is_available() {
        return apple::is_enrolled().unwrap_or(false);
    }
    is_plist_enabled()
}

/// 检测是否带了旧版 LaunchAgent plist 的开机自启参数 `--flag1`（可在 `setup` 早期调用）
pub fn is_autolaunch_arg() -> bool {
    std::env::args().any(|a| a == LAUNCH_ARG)
}

/// 检测当前进程是否由开机自启启动（需在 `RunEvent::Ready` / `applicationDidFinishLaunching` 内调用）
pub fn is_autolaunch() -> bool {
    // 方式 1: 命令行参数 --flag1（LaunchAgent plist 方式）
    if is_autolaunch_arg() {
        return true;
    }
    // 方式 2: macOS 登录项 AppleEvent 标记（SMAppService / 系统设置 → 登录项）
    if apple::is_launched_as_login_item() {
        return true;
    }
    false
}

/// Tauri command: 启用开机自启
#[tauri::command]
pub fn enable_autostart() -> Result<(), String> {
    enable()
}

/// Tauri command: 禁用开机自启
#[tauri::command]
pub fn disable_autostart() -> Result<(), String> {
    disable()
}

/// Tauri command: 检查开机自启状态
#[tauri::command]
pub fn is_autostart_enabled() -> bool {
    is_enabled()
}
