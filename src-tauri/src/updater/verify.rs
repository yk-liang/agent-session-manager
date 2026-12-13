//! 替换前对已通过 Ed25519 验签的更新包做二次结构与代码签名核验。
//! 在私有临时目录中解包校验 Bundle ID、版本号与 `codesign --verify`，
//! 确认无损后再放行原地原子替换。

use flate2::read::GzDecoder;
use semver::Version;
use std::{
    fs,
    io::Cursor,
    path::{Path, PathBuf},
    process::Command,
};
use tar::Archive;

/// 防止恶意或损坏的归档解压膨胀占用过多磁盘空间（当前通用包解压后约数十 MiB）。
const MAX_UNPACKED_BYTES: u64 = 512 * 1024 * 1024;
const MAX_ARCHIVE_ENTRIES: usize = 20_000;

/// 解包更新归档并校验其包含唯一的 `.app` Bundle、元数据匹配且 macOS 代码签名完整。
pub fn verify_archive_bundle(
    bytes: &[u8],
    expected_bundle_id: &str,
    expected_version: &str,
) -> Result<(), String> {
    verify_archive_bundle_with_codesign(bytes, expected_bundle_id, expected_version, run_codesign_verify)
}

fn verify_archive_bundle_with_codesign<F>(
    bytes: &[u8],
    expected_bundle_id: &str,
    expected_version: &str,
    codesign_verifier: F,
) -> Result<(), String>
where
    F: FnOnce(&Path) -> Result<(), String>,
{
    let staging = tempfile::Builder::new()
        .prefix("asm-update-verify-")
        .tempdir()
        .map_err(|error| {
            eprintln!("Failed to create staging directory for update verification: {error}");
            "无法创建更新校验临时目录，原有应用未受影响。".to_string()
        })?;

    unpack_archive_safely(bytes, staging.path())?;
    let app_bundle = find_single_app_bundle(staging.path())?;
    verify_bundle_plist(&app_bundle, expected_bundle_id, expected_version)?;
    codesign_verifier(&app_bundle)?;
    Ok(())
}

fn unpack_archive_safely(bytes: &[u8], staging_dir: &Path) -> Result<(), String> {
    let decoder = GzDecoder::new(Cursor::new(bytes));
    let mut archive = Archive::new(decoder);
    let entries = archive.entries().map_err(|error| {
        eprintln!("Failed to read update tar.gz archive entries: {error}");
        "更新包归档格式损坏，已取消安装。".to_string()
    })?;

    let mut total_bytes: u64 = 0;
    let mut count: usize = 0;
    for entry in entries {
        count += 1;
        if count > MAX_ARCHIVE_ENTRIES {
            eprintln!("Update archive exceeded maximum entry count: {count}");
            return Err("更新包文件数量异常，已取消安装。".into());
        }
        let mut entry = entry.map_err(|error| {
            eprintln!("Failed to decode update archive entry: {error}");
            "更新包内容损坏，已取消安装。".to_string()
        })?;
        total_bytes = total_bytes.saturating_add(entry.size());
        if total_bytes > MAX_UNPACKED_BYTES {
            eprintln!("Update archive exceeded maximum unpacked size: {total_bytes} bytes");
            return Err("更新包解压体积超出安全限制，已取消安装。".into());
        }
        let unpacked = entry.unpack_in(staging_dir).map_err(|error| {
            eprintln!("Failed to unpack update archive entry: {error}");
            "更新包解包失败，已取消安装。".to_string()
        })?;
        if !unpacked {
            eprintln!("Rejected unsafe path inside update archive");
            return Err("更新包包含不安全路径，已取消安装。".into());
        }
    }
    Ok(())
}

fn find_single_app_bundle(staging_dir: &Path) -> Result<PathBuf, String> {
    let mut apps = Vec::new();
    let entries = fs::read_dir(staging_dir).map_err(|error| {
        eprintln!("Failed to list unpacked staging directory: {error}");
        "无法读取已解包的更新内容。".to_string()
    })?;
    for entry in entries {
        let entry = entry.map_err(|error| {
            eprintln!("Failed to inspect unpacked entry: {error}");
            "无法读取已解包的更新内容。".to_string()
        })?;
        let path = entry.path();
        let meta = fs::symlink_metadata(&path).map_err(|error| {
            eprintln!("Failed to stat unpacked entry {}: {error}", path.display());
            "无法校验已解包的更新内容。".to_string()
        })?;
        if meta.is_dir() && !meta.file_type().is_symlink() && path.extension().and_then(|s| s.to_str()) == Some("app") {
            apps.push(path);
        }
    }
    if apps.len() != 1 {
        eprintln!("Expected exactly 1 .app bundle in update archive, found {}", apps.len());
        return Err("更新包内未找到完整的应用包，已取消安装。".into());
    }
    Ok(apps.remove(0))
}

fn verify_bundle_plist(
    app_bundle: &Path,
    expected_bundle_id: &str,
    expected_version: &str,
) -> Result<(), String> {
    let plist = app_bundle.join("Contents/Info.plist");
    let meta = fs::symlink_metadata(&plist).map_err(|error| {
        eprintln!("Missing Info.plist in staged bundle: {error}");
        "更新包缺少应用清单（Info.plist），已取消安装。".to_string()
    })?;
    if !meta.is_file() || meta.file_type().is_symlink() {
        eprintln!("Staged Info.plist is not a regular file");
        return Err("更新包应用清单异常，已取消安装。".into());
    }

    let bundle_id = read_plist_string(&plist, ":CFBundleIdentifier")?;
    if bundle_id != expected_bundle_id {
        eprintln!(
            "Staged bundle identifier mismatch: expected {expected_bundle_id}, got {bundle_id}"
        );
        return Err("更新包应用标识不匹配，已取消安装。".into());
    }

    let bundle_version = read_plist_string(&plist, ":CFBundleShortVersionString")?;
    if !versions_match(&bundle_version, expected_version) {
        eprintln!(
            "Staged bundle version mismatch: expected {expected_version}, got {bundle_version}"
        );
        return Err(format!(
            "更新包版本（{bundle_version}）与更新清单声明（{expected_version}）不一致，已取消安装。"
        ));
    }

    Ok(())
}

fn versions_match(bundle_version: &str, expected_version: &str) -> bool {
    let left = bundle_version.trim().trim_start_matches('v');
    let right = expected_version.trim().trim_start_matches('v');
    match (Version::parse(left), Version::parse(right)) {
        (Ok(a), Ok(b)) => a == b,
        _ => left == right,
    }
}

#[cfg(target_os = "macos")]
fn read_plist_string(plist: &Path, key: &str) -> Result<String, String> {
    let output = Command::new("/usr/libexec/PlistBuddy")
        .args(["-c", &format!("Print {key}")])
        .arg(plist)
        .output()
        .map_err(|error| {
            eprintln!("Failed to execute PlistBuddy for {key}: {error}");
            "无法读取更新包版本信息，已取消安装。".to_string()
        })?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        eprintln!("PlistBuddy failed for {key}: {}", stderr.trim());
        return Err("更新包缺少必要的版本或标识字段，已取消安装。".into());
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

#[cfg(not(target_os = "macos"))]
fn read_plist_string(_plist: &Path, _key: &str) -> Result<String, String> {
    Err("当前系统不支持 macOS 应用包校验。".into())
}

#[cfg(target_os = "macos")]
fn run_codesign_verify(app_bundle: &Path) -> Result<(), String> {
    let output = Command::new("/usr/bin/codesign")
        .args(["--verify", "--deep", "--strict", "--all-architectures"])
        .arg(app_bundle)
        .output()
        .map_err(|error| {
            eprintln!("Failed to run codesign verification on staged app: {error}");
            "无法执行应用签名完整性校验，已取消安装。".to_string()
        })?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        eprintln!("Staged app failed codesign verification: {}", stderr.trim());
        return Err("更新包代码签名校验未通过，原有应用未受影响。".into());
    }
    Ok(())
}

#[cfg(not(target_os = "macos"))]
fn run_codesign_verify(_app_bundle: &Path) -> Result<(), String> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{write::GzEncoder, Compression};
    use std::io::Write;

    fn build_tar_gz(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let encoder = GzEncoder::new(Vec::new(), Compression::default());
        let mut builder = tar::Builder::new(encoder);
        for (path, content) in entries {
            let mut header = tar::Header::new_gnu();
            header.set_size(content.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            builder.append_data(&mut header, path, *content).unwrap();
        }
        let mut encoder = builder.into_inner().unwrap();
        encoder.flush().unwrap();
        encoder.finish().unwrap()
    }

    fn plist_xml(bundle_id: &str, version: &str) -> Vec<u8> {
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleIdentifier</key>
  <string>{bundle_id}</string>
  <key>CFBundleShortVersionString</key>
  <string>{version}</string>
</dict>
</plist>"#
        )
        .into_bytes()
    }

    #[test]
    fn rejects_corrupt_archive() {
        let err = verify_archive_bundle_with_codesign(b"not-a-gzip", "com.example.app", "0.2.0", |_| Ok(()))
            .unwrap_err();
        assert!(err.contains("归档") || err.contains("损坏"));
    }

    #[test]
    fn rejects_archive_without_app_bundle() {
        let archive = build_tar_gz(&[("README.txt", b"hello")]);
        let err = verify_archive_bundle_with_codesign(&archive, "com.example.app", "0.2.0", |_| Ok(()))
            .unwrap_err();
        assert!(err.contains("应用包"));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn verifies_matching_plist_and_rejects_mismatched_metadata() {
        let valid = build_tar_gz(&[(
            "Agent Session Manager.app/Contents/Info.plist",
            &plist_xml("com.liangyukun.agent-session-manager", "0.1.42"),
        )]);
        assert!(verify_archive_bundle_with_codesign(
            &valid,
            "com.liangyukun.agent-session-manager",
            "0.1.42",
            |_| Ok(()),
        )
        .is_ok());

        let wrong_id = verify_archive_bundle_with_codesign(
            &valid,
            "com.other.app",
            "0.1.42",
            |_| Ok(()),
        )
        .unwrap_err();
        assert!(wrong_id.contains("应用标识"));

        let wrong_ver = verify_archive_bundle_with_codesign(
            &valid,
            "com.liangyukun.agent-session-manager",
            "0.1.43",
            |_| Ok(()),
        )
        .unwrap_err();
        assert!(wrong_ver.contains("版本"));
    }
}
