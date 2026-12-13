//! macOS 运行路径与原地替换可行性探测。
//! 在下载或替换前拦截开发态、只读 DMG 挂载卷与 App Translocation，
//! 并区分可免密写入与需要管理员授权的安装目录。

use serde::Serialize;
use std::path::{Component, Path, PathBuf};

/// 当前已安装应用是否支持原地替换更新的探测结果。
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct UpdateEligibility {
    pub can_in_app_update: bool,
    /// `writable` | `needsElevation` | `readOnlyVolume` | `appTranslocated` | `notBundled` | `missingPubkey`
    pub reason: String,
    pub app_path: Option<String>,
    pub message: Option<String>,
}

impl UpdateEligibility {
    pub fn missing_pubkey(app_path: Option<String>) -> Self {
        Self {
            can_in_app_update: false,
            reason: "missingPubkey".into(),
            app_path,
            message: Some("当前构建未配置更新验签公钥，无法执行应用内更新，请前往 GitHub 手动下载。".into()),
        }
    }
}

/// 从可执行文件路径向上解析 `.app` Bundle 根目录（`<App>.app/Contents/MacOS/<bin>`）。
pub fn locate_app_bundle(exe_path: &Path) -> Option<PathBuf> {
    let macos_dir = exe_path.parent()?;
    if macos_dir.file_name().and_then(|s| s.to_str()) != Some("MacOS") {
        return None;
    }
    let contents_dir = macos_dir.parent()?;
    if contents_dir.file_name().and_then(|s| s.to_str()) != Some("Contents") {
        return None;
    }
    let app_dir = contents_dir.parent()?;
    if app_dir.extension().and_then(|s| s.to_str()) != Some("app") {
        return None;
    }
    Some(app_dir.to_path_buf())
}

/// 判断路径是否处于 macOS Gatekeeper App Translocation 随机只读运行目录。
pub fn is_app_translocated(path: &Path) -> bool {
    path.components().any(|component| {
        matches!(
            component,
            Component::Normal(name) if name.to_str() == Some("AppTranslocation")
        )
    })
}

/// 纯函数判定核心，便于单元测试覆盖所有运行路径分支。
pub fn evaluate_executable<FReadOnly, FWritable>(
    exe_path: &Path,
    is_read_only: FReadOnly,
    is_writable: FWritable,
) -> UpdateEligibility
where
    FReadOnly: FnOnce(&Path) -> bool,
    FWritable: FnOnce(&Path) -> bool,
{
    let Some(app_path) = locate_app_bundle(exe_path) else {
        return UpdateEligibility {
            can_in_app_update: false,
            reason: "notBundled".into(),
            app_path: None,
            message: Some("当前处于开发运行环境，无法执行应用内替换。".into()),
        };
    };

    let app_path_string = Some(app_path.to_string_lossy().into_owned());

    if is_app_translocated(&app_path) {
        return UpdateEligibility {
            can_in_app_update: false,
            reason: "appTranslocated".into(),
            app_path: app_path_string,
            message: Some(
                "请先将应用移至「应用程序」文件夹（/Applications 或 ~/Applications）后再使用应用内更新。"
                    .into(),
            ),
        };
    }

    if is_read_only(&app_path) {
        return UpdateEligibility {
            can_in_app_update: false,
            reason: "readOnlyVolume".into(),
            app_path: app_path_string,
            message: Some(
                "当前应用运行在只读磁盘映像中，请先将其拖入「应用程序」文件夹后再使用应用内更新。"
                    .into(),
            ),
        };
    }

    if is_writable(&app_path) {
        UpdateEligibility {
            can_in_app_update: true,
            reason: "writable".into(),
            app_path: app_path_string,
            message: None,
        }
    } else {
        UpdateEligibility {
            can_in_app_update: true,
            reason: "needsElevation".into(),
            app_path: app_path_string,
            message: Some("当前安装目录需要管理员权限，替换应用时系统将请求管理员授权。".into()),
        }
    }
}

/// 探测当前运行进程的安装目录更新资格。
pub fn inspect_current_target(pubkey_configured: bool) -> UpdateEligibility {
    let Ok(exe) = std::env::current_exe() else {
        return UpdateEligibility {
            can_in_app_update: false,
            reason: "notBundled".into(),
            app_path: None,
            message: Some("无法定位当前应用安装路径，请前往 GitHub 手动下载。".into()),
        };
    };
    let mut eligibility = evaluate_executable(&exe, is_read_only_volume, can_write_bundle_in_place);
    if eligibility.can_in_app_update && !pubkey_configured {
        eligibility = UpdateEligibility::missing_pubkey(eligibility.app_path);
    }
    eligibility
}

#[cfg(target_os = "macos")]
fn is_read_only_volume(path: &Path) -> bool {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let Ok(c_path) = CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    let mut stat: libc::statfs = unsafe { std::mem::zeroed() };
    // SAFETY: `c_path` 是有效的 NUL 结尾路径，`stat` 指向已分配的栈上结构体。
    if unsafe { libc::statfs(c_path.as_ptr(), &mut stat) } != 0 {
        return false;
    }
    (stat.f_flags & (libc::MNT_RDONLY as u32)) != 0
}

#[cfg(not(target_os = "macos"))]
fn is_read_only_volume(_path: &Path) -> bool {
    false
}

#[cfg(unix)]
fn can_write_bundle_in_place(app_path: &Path) -> bool {
    let Some(parent) = app_path.parent() else {
        return false;
    };
    access_writable(app_path) && access_writable(parent)
}

#[cfg(not(unix))]
fn can_write_bundle_in_place(_app_path: &Path) -> bool {
    false
}

#[cfg(unix)]
fn access_writable(path: &Path) -> bool {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let Ok(c_path) = CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: `c_path` 指向有效 NUL 结尾字节串，仅做只读权限查询。
    unsafe { libc::access(c_path.as_ptr(), libc::W_OK) == 0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_dev_binary_as_not_bundled() {
        let result = evaluate_executable(
            Path::new("/Users/dev/repo/src-tauri/target/debug/agent-session-manager"),
            |_| false,
            |_| true,
        );
        assert!(!result.can_in_app_update);
        assert_eq!(result.reason, "notBundled");
        assert!(result.app_path.is_none());
    }

    #[test]
    fn detects_app_translocation_before_other_checks() {
        let result = evaluate_executable(
            Path::new(
                "/private/var/folders/xx/abc/T/AppTranslocation/1234-5678/d/Agent Session Manager.app/Contents/MacOS/agent-session-manager",
            ),
            |_| false,
            |_| true,
        );
        assert!(!result.can_in_app_update);
        assert_eq!(result.reason, "appTranslocated");
    }

    #[test]
    fn detects_read_only_dmg_volume() {
        let result = evaluate_executable(
            Path::new("/Volumes/Agent Session Manager/Agent Session Manager.app/Contents/MacOS/agent-session-manager"),
            |_| true,
            |_| false,
        );
        assert!(!result.can_in_app_update);
        assert_eq!(result.reason, "readOnlyVolume");
    }

    #[test]
    fn distinguishes_writable_and_needs_elevation() {
        let exe = Path::new("/Applications/Agent Session Manager.app/Contents/MacOS/agent-session-manager");
        let writable = evaluate_executable(exe, |_| false, |_| true);
        assert!(writable.can_in_app_update);
        assert_eq!(writable.reason, "writable");
        assert_eq!(writable.app_path.as_deref(), Some("/Applications/Agent Session Manager.app"));

        let elevated = evaluate_executable(exe, |_| false, |_| false);
        assert!(elevated.can_in_app_update);
        assert_eq!(elevated.reason, "needsElevation");
        assert!(elevated.message.is_some());
    }
}
