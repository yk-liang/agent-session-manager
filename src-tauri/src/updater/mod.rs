//! 应用内更新状态机与 Tauri 命令入口。
//! 由 Rust 后端统一收口检查、下载、Ed25519 验签、解包签名复核、原子替换与安全重启，
//! 保持 WebView 最小权限面与严格生产 CSP。

pub mod preflight;
mod relaunch;
mod verify;

use crate::{ConfigEditGuard, DeleteGuard};
use preflight::UpdateEligibility;
use semver::Version;
use serde::Serialize;
use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex,
    },
    time::{Duration, Instant},
};
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_updater::{Update, UpdaterExt};
use url::{Host, Url};

pub const DEFAULT_MANIFEST_ENDPOINT: &str =
    "https://github.com/yk-liang/agent-session-manager/releases/latest/download/latest.json";
pub const RELEASES_LATEST_URL: &str =
    "https://github.com/yk-liang/agent-session-manager/releases/latest";
const RELEASES_TAG_PREFIX: &str =
    "https://github.com/yk-liang/agent-session-manager/releases/tag/v";
#[cfg(feature = "updater-rehearsal")]
const TEST_ENDPOINT_ENV: &str = "ASM_UPDATER_TEST_ENDPOINT";
const EXPECTED_BUNDLE_ID: &str = "com.liangyukun.agent-session-manager";
const CHECK_TIMEOUT: Duration = Duration::from_secs(20);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(300);
const COLLECTOR_STOP_TIMEOUT: Duration = Duration::from_secs(3);
const PROGRESS_EMIT_INTERVAL: Duration = Duration::from_millis(150);

/// 供 `scripts/rehearse-update.mjs` 执行的端到端真包演练核心：
/// 在真实 `tauri-plugin-updater` 链路上验证回环清单拉取、Ed25519 验签与篡改拦截、
/// 解包 `Info.plist` + `codesign --verify` 复核以及 `.app` 原子替换。
pub fn run_rehearsal(context: tauri::Context) {
    let required_env = |key: &str| {
        std::env::var(key)
            .ok()
            .filter(|v| !v.trim().is_empty())
            .unwrap_or_else(|| panic!("Missing required environment variable: {key}"))
    };

    let old_app = PathBuf::from(required_env("ASM_REHEARSAL_OLD_APP"));
    let endpoint_raw = required_env("ASM_REHEARSAL_ENDPOINT");
    let pubkey = required_env("ASM_REHEARSAL_PUBKEY");
    let expected_version = required_env("ASM_REHEARSAL_EXPECTED_VERSION");

    let endpoint = parse_test_endpoint(&endpoint_raw)
        .unwrap_or_else(|| panic!("Rehearsal endpoint must be loopback http(s): {endpoint_raw}"));
    let old_exe = old_app.join("Contents/MacOS/agent-session-manager");
    assert!(
        old_exe.is_file(),
        "Expected executable inside old app bundle: {}",
        old_exe.display()
    );

    let app = tauri::Builder::default()
        .setup(|app| {
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.hide();
            }
            Ok(())
        })
        .plugin(tauri_plugin_updater::Builder::new().pubkey(pubkey).build())
        .build(context)
        .expect("build headless tauri rehearsal context");

    let updater = app
        .updater_builder()
        .executable_path(&old_exe)
        .no_proxy()
        .configure_client(|client| configure_http_client(client, true))
        .version_comparator(|current, release| is_stable_newer_version(&current, &release.version))
        .endpoints(vec![endpoint])
        .expect("accept loopback rehearsal endpoint")
        .build()
        .expect("build updater");

    tauri::async_runtime::block_on(async {
        let update = updater
            .check()
            .await
            .expect("check loopback manifest")
            .expect("expected newer update to be detected");
        assert_eq!(
            update.version, expected_version,
            "announced version should match rehearsal target"
        );
        validate_download_url(&update.download_url, true)
            .expect("loopback download URL must pass validation");
        println!(
            "Checked update successfully: v{} -> v{}",
            update.current_version, update.version
        );

        let mut downloaded_chunks = 0usize;
        let bytes = update
            .download(
                |chunk_len, _| {
                    if chunk_len > 0 {
                        downloaded_chunks += 1;
                    }
                },
                || {},
            )
            .await
            .expect("download and verify Ed25519 signature");
        assert!(downloaded_chunks > 0 && !bytes.is_empty());
        println!("Downloaded and Ed25519-verified {} bytes", bytes.len());

        // 篡改 1 字节必须被 Ed25519 验签拒绝。
        let mut tampered = bytes.clone();
        let mid = tampered.len() / 2;
        tampered[mid] ^= 0xff;
        assert!(
            update.verify(&tampered).is_err(),
            "tampered payload must fail Ed25519 signature verification"
        );
        println!("Confirmed tampered payload is rejected by Ed25519 verification");

        verify::verify_archive_bundle(&bytes, EXPECTED_BUNDLE_ID, &expected_version)
            .expect("verify unpacked Info.plist and codesign integrity");
        println!("Verified unpacked bundle metadata and codesign integrity");

        update
            .install(&bytes)
            .expect("atomically replace staged .app bundle");
        println!("Atomically replaced {}", old_app.display());
    });
}

/// 原子替换与重启前的退出锁；置位时禁止关闭窗口与退出应用，防止半途中断损坏应用。
#[derive(Default)]
pub struct UpdateInstallGuard(pub AtomicBool);

/// 释放安装退出锁的 RAII 守卫，保证任意错误分支都会恢复窗口可关闭状态。
struct InstallGuardLease<'a> {
    flag: &'a AtomicBool,
    active: bool,
}

impl<'a> InstallGuardLease<'a> {
    fn acquire(flag: &'a AtomicBool) -> Self {
        flag.store(true, Ordering::SeqCst);
        Self { flag, active: true }
    }

    fn release_for_exit(mut self) {
        self.flag.store(false, Ordering::SeqCst);
        self.active = false;
    }
}

impl Drop for InstallGuardLease<'_> {
    fn drop(&mut self) {
        if self.active {
            self.flag.store(false, Ordering::SeqCst);
        }
    }
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct UpdateInfo {
    pub current_version: String,
    pub version: String,
    pub pub_date: Option<String>,
    pub notes: String,
    pub release_url: String,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(
    tag = "phase",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum UpdateSnapshot {
    Idle,
    Checking {
        manual: bool,
    },
    UpToDate {
        manual: bool,
    },
    Available {
        info: UpdateInfo,
        eligibility: UpdateEligibility,
    },
    Downloading {
        info: UpdateInfo,
        downloaded_bytes: u64,
        total_bytes: Option<u64>,
    },
    ReadyToInstall {
        info: UpdateInfo,
    },
    Installing {
        info: UpdateInfo,
        /// `verifying` | `replacing` | `restarting`
        stage: String,
    },
    /// 磁盘上的 `.app` 已完成原子替换，仅自动重启步骤未能完成；禁止再次触发下载或替换。
    InstalledPendingRestart {
        info: UpdateInfo,
        message: String,
    },
    Error {
        manual: bool,
        /// `check` | `download` | `verify` | `install`
        stage: String,
        message: String,
        info: Option<UpdateInfo>,
        release_url: String,
        /// 当手动复检失败但内存中仍保留已通过验签的可安装包时，提供给前端离线安装入口。
        ready_info: Option<UpdateInfo>,
    },
}

/// 推给前端的完整更新状态（携带当前运行版本号与单调递增序号，拒绝旧快照倒灌）。
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct UpdateStatus {
    pub seq: u64,
    pub current_version: String,
    #[serde(flatten)]
    pub snapshot: UpdateSnapshot,
}

/// 将已验签的更新包字节与其对应的 `Update` 验签上下文成对缓存，防止同版本重打资产导致上下文错配。
struct DownloadedPackage {
    update: Update,
    info: UpdateInfo,
    bytes: Vec<u8>,
}

#[derive(Default)]
struct Inner {
    seq: u64,
    snapshot: UpdateSnapshot,
    available_update: Option<Update>,
    available_info: Option<UpdateInfo>,
    downloaded_package: Option<DownloadedPackage>,
    installed_app_path: Option<PathBuf>,
    download_task: Option<tauri::async_runtime::JoinHandle<()>>,
    download_generation: u64,
    check_generation: u64,
    /// 静默检查进行期间若用户又主动触发手动检查，置 true 以确保结果必然给出明确用户反馈。
    pending_manual_check: bool,
    allow_loopback_http: bool,
}

impl Inner {
    fn current_status(&self, app: &AppHandle) -> UpdateStatus {
        status_of(app, self.seq, self.snapshot.clone())
    }

    fn advance(&mut self, app: &AppHandle, snapshot: UpdateSnapshot) -> UpdateStatus {
        self.seq = self.seq.saturating_add(1);
        self.snapshot = snapshot.clone();
        status_of(app, self.seq, snapshot)
    }
}

impl Default for UpdateSnapshot {
    fn default() -> Self {
        Self::Idle
    }
}

/// 受控更新状态机，托管为 Tauri 全局状态。
#[derive(Default)]
pub struct UpdateManager {
    inner: Mutex<Inner>,
}

impl UpdateManager {
    pub fn current_status(&self, app: &AppHandle) -> UpdateStatus {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.current_status(app)
    }

    fn set_and_emit(&self, app: &AppHandle, snapshot: UpdateSnapshot) -> UpdateStatus {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let status = inner.advance(app, snapshot);
        drop(inner);
        let _ = app.emit("app-update-state", &status);
        status
    }
}

fn status_of(app: &AppHandle, seq: u64, snapshot: UpdateSnapshot) -> UpdateStatus {
    UpdateStatus {
        seq,
        current_version: app.package_info().version.to_string(),
        snapshot,
    }
}

fn is_loopback_host(url: &Url) -> bool {
    match url.host() {
        Some(Host::Domain(domain)) => domain.eq_ignore_ascii_case("localhost"),
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    }
}

fn is_safe_loopback_url(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https")
        && url.username().is_empty()
        && url.password().is_none()
        && is_loopback_host(url)
}

/// 解析 `ASM_UPDATER_TEST_ENDPOINT` 本机回环演练覆盖地址；非回环或带凭据的地址一律拒绝。
pub(crate) fn parse_test_endpoint(raw: &str) -> Option<Url> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let parsed = Url::parse(trimmed).ok()?;
    if !is_safe_loopback_url(&parsed) {
        return None;
    }
    Some(parsed)
}

/// 生产模式强制所有请求与重定向均使用 HTTPS；回环演练模式强制首跳与重定向均仅允许无凭据本机回环地址。
fn configure_http_client(
    builder: reqwest::ClientBuilder,
    is_loopback_test: bool,
) -> reqwest::ClientBuilder {
    if is_loopback_test {
        builder.redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() >= 10 {
                attempt.error("too many redirects during loopback update check")
            } else if is_safe_loopback_url(attempt.url()) {
                attempt.follow()
            } else {
                attempt.error("loopback update mode forbids redirecting to non-loopback or credentialed URL")
            }
        }))
    } else {
        builder.https_only(true)
    }
}

/// 生产模式严格要求下载链接为 HTTPS；回环演练模式要求首跳与重定向均严格落在无凭据 loopback 主机。
pub(crate) fn validate_download_url(url: &Url, is_loopback_test: bool) -> Result<(), String> {
    if is_loopback_test {
        if is_safe_loopback_url(url) {
            return Ok(());
        }
        eprintln!("Rejected non-loopback or credentialed update download URL in loopback rehearsal mode: {url}");
        return Err("演练模式下更新包下载地址必须为无凭据的本机回环地址，已拒绝下载。".into());
    }
    if url.scheme() == "https" {
        return Ok(());
    }
    eprintln!("Rejected non-HTTPS update download URL: {url}");
    Err("更新清单中的下载地址未使用受信任的 HTTPS 协议，已拒绝下载。".into())
}

#[cfg(feature = "updater-rehearsal")]
fn resolve_manifest_endpoint() -> (Url, bool) {
    if let Ok(raw) = std::env::var(TEST_ENDPOINT_ENV) {
        if let Some(url) = parse_test_endpoint(&raw) {
            eprintln!("Using loopback updater test endpoint from {TEST_ENDPOINT_ENV}: {url}");
            return (url, true);
        }
        if !raw.trim().is_empty() {
            eprintln!(
                "Ignoring invalid {TEST_ENDPOINT_ENV} override; only loopback http(s) endpoints are permitted"
            );
        }
    }
    (
        Url::parse(DEFAULT_MANIFEST_ENDPOINT).expect("default manifest endpoint must be valid URL"),
        false,
    )
}

#[cfg(not(feature = "updater-rehearsal"))]
fn resolve_manifest_endpoint() -> (Url, bool) {
    (
        Url::parse(DEFAULT_MANIFEST_ENDPOINT).expect("default manifest endpoint must be valid URL"),
        false,
    )
}

fn has_configured_pubkey(app: &AppHandle) -> bool {
    app.config()
        .plugins
        .0
        .get("updater")
        .and_then(|value| value.get("pubkey"))
        .and_then(|value| value.as_str())
        .is_some_and(|key| !key.trim().is_empty())
}

fn release_url_for(version: &str) -> String {
    let clean = version.trim().trim_start_matches('v');
    format!("{RELEASES_TAG_PREFIX}{clean}")
}

fn is_stable_newer_version(current: &Version, candidate: &Version) -> bool {
    candidate.pre.is_empty() && candidate > current
}

/// 判断已缓存的已验签更新包与新拉取的清单是否指向同一版本、同一签名与同一资产 URL。
fn same_release_artifact(
    cached_version: &str,
    cached_signature: &str,
    cached_url: &Url,
    new_version: &str,
    new_signature: &str,
    new_url: &Url,
) -> bool {
    cached_version == new_version
        && cached_signature == new_signature
        && cached_url == new_url
}

/// 判断某个快照下是否允许启动 `download_update`（拒绝 `Checking`/`Idle`/`UpToDate`/`InstalledPendingRestart`）。
fn can_start_download_from(snapshot: &UpdateSnapshot) -> bool {
    matches!(snapshot, UpdateSnapshot::Available { .. })
        || matches!(
            snapshot,
            UpdateSnapshot::Error {
                stage,
                info: Some(_),
                ..
            } if matches!(stage.as_str(), "download" | "verify" | "install")
        )
}

/// 判断某个快照下是否允许执行 `install_and_restart_update`（仅允许 `ReadyToInstall` 或保留了离线就绪包的复检错误态）。
fn can_install_from(snapshot: &UpdateSnapshot) -> bool {
    matches!(
        snapshot,
        UpdateSnapshot::ReadyToInstall { .. }
            | UpdateSnapshot::Error {
                ready_info: Some(_),
                ..
            }
    )
}

fn format_check_error(error: &tauri_plugin_updater::Error) -> String {
    match error {
        tauri_plugin_updater::Error::ReleaseNotFound => {
            "暂未在 GitHub Releases 找到可用的更新清单，请稍后重试或前往发布页查看。".into()
        }
        tauri_plugin_updater::Error::TargetsNotFound(_)
        | tauri_plugin_updater::Error::TargetNotFound(_) => {
            "当前发行版尚未提供适配本机的 macOS 更新包，请前往 GitHub 手动下载。".into()
        }
        tauri_plugin_updater::Error::Reqwest(err) if err.is_timeout() => {
            "连接 GitHub 检查更新超时，请检查网络或代理设置后重试。".into()
        }
        tauri_plugin_updater::Error::Reqwest(_) | tauri_plugin_updater::Error::Network(_) => {
            "无法连接 GitHub 获取更新信息，请检查网络或代理设置后重试。".into()
        }
        _ => "检查更新失败，请稍后重试或前往 GitHub 手动下载。".into(),
    }
}

fn format_download_error(error: &tauri_plugin_updater::Error) -> (&'static str, String) {
    match error {
        tauri_plugin_updater::Error::Minisign(_)
        | tauri_plugin_updater::Error::Base64(_)
        | tauri_plugin_updater::Error::SignatureUtf8(_)
        | tauri_plugin_updater::Error::MissingSignedVersion
        | tauri_plugin_updater::Error::SignedVersionMismatch { .. } => (
            "verify",
            "更新包签名校验未通过，已自动放弃安装，原有应用未受影响。".into(),
        ),
        tauri_plugin_updater::Error::Reqwest(err) if err.is_timeout() => (
            "download",
            "下载更新超时，请检查网络或代理设置后重试。".into(),
        ),
        _ => (
            "download",
            "下载更新包失败，原有应用未受影响，请重试或前往 GitHub 手动下载。".into(),
        ),
    }
}

fn format_install_error(error: &tauri_plugin_updater::Error) -> String {
    match error {
        tauri_plugin_updater::Error::PreviousAppNotRestored(backup_path) => format!(
            "替换应用失败且未能自动恢复原位置，旧版应用已保留在：{}。请手动还原或重新安装。",
            backup_path.display()
        ),
        tauri_plugin_updater::Error::Io(io_err)
            if io_err.kind() == std::io::ErrorKind::PermissionDenied =>
        {
            "未获得修改安装目录的权限（可能取消了管理员授权），原有应用保持不变。".into()
        }
        tauri_plugin_updater::Error::TempDirNotOnSameMountPoint => {
            "当前应用所在磁盘无法创建同卷临时目录，请先将应用移至「应用程序」文件夹后再试。".into()
        }
        _ => "替换本地应用失败，原有应用未受影响，请重试或前往 GitHub 手动下载。".into(),
    }
}

#[tauri::command]
pub fn get_update_state(app: AppHandle, manager: tauri::State<'_, UpdateManager>) -> UpdateStatus {
    manager.current_status(&app)
}

#[tauri::command]
pub async fn check_for_update(
    app: AppHandle,
    manager: tauri::State<'_, UpdateManager>,
    manual: bool,
) -> Result<UpdateStatus, String> {
    let (previous, check_gen, checking_status) = {
        let mut inner = manager.inner.lock().unwrap_or_else(|e| e.into_inner());
        match &inner.snapshot {
            UpdateSnapshot::Checking { manual: in_flight_manual } => {
                // 若后台静默检查正在进行中而用户此时发起了手动检查，将其升级为手动语义，
                // 保证结束时必然输出 UpToDate 或 Error 而不会落回 Idle 让弹窗一直转圈。
                if manual && !*in_flight_manual {
                    inner.pending_manual_check = true;
                    let status = inner.advance(&app, UpdateSnapshot::Checking { manual: true });
                    drop(inner);
                    let _ = app.emit("app-update-state", &status);
                    return Ok(status);
                }
                return Ok(inner.current_status(&app));
            }
            UpdateSnapshot::Downloading { .. }
            | UpdateSnapshot::Installing { .. }
            | UpdateSnapshot::InstalledPendingRestart { .. } => {
                return Ok(inner.current_status(&app));
            }
            UpdateSnapshot::ReadyToInstall { .. } if !manual => {
                return Ok(inner.current_status(&app));
            }
            other => {
                let prev = other.clone();
                inner.check_generation = inner.check_generation.wrapping_add(1);
                inner.pending_manual_check = manual;
                let status = inner.advance(&app, UpdateSnapshot::Checking { manual });
                (prev, inner.check_generation, status)
            }
        }
    };

    let _ = app.emit("app-update-state", &checking_status);

    let (endpoint, is_loopback_test) = resolve_manifest_endpoint();
    let mut builder = app
        .updater_builder()
        .timeout(CHECK_TIMEOUT)
        .configure_client(move |client| configure_http_client(client, is_loopback_test))
        .version_comparator(|current, release| is_stable_newer_version(&current, &release.version));
    if is_loopback_test {
        // 本机回环演练禁用系统代理，避免本机代理劫持 127.0.0.1。
        builder = builder.no_proxy();
    }
    let updater = match builder.endpoints(vec![endpoint]).and_then(|b| b.build()) {
        Ok(updater) => updater,
        Err(error) => {
            eprintln!("Failed to initialize updater client: {error}");
            return Ok(finish_check_error(
                &app,
                &manager,
                check_gen,
                previous,
                "更新组件初始化失败，请稍后重试或前往 GitHub 手动下载。".into(),
                RELEASES_LATEST_URL.into(),
            ));
        }
    };

    match updater.check().await {
        Ok(Some(update)) => {
            if let Err(message) = validate_download_url(&update.download_url, is_loopback_test) {
                return Ok(finish_check_error(
                    &app,
                    &manager,
                    check_gen,
                    previous,
                    message,
                    release_url_for(&update.version),
                ));
            }

            let info = UpdateInfo {
                current_version: update.current_version.clone(),
                version: update.version.clone(),
                pub_date: update.date.map(|d| d.to_string()),
                notes: update.body.clone().unwrap_or_default(),
                release_url: release_url_for(&update.version),
            };
            let eligibility = preflight::inspect_current_target(has_configured_pubkey(&app));

            let mut inner = manager.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.check_generation != check_gen {
                return Ok(inner.current_status(&app));
            }
            inner.pending_manual_check = false;

            // 仅当远端版本、签名与下载地址与已缓存包完全一致时才保留就绪态，
            // 避免同版本附件被重打后出现旧字节配新签名上下文的验签失败。
            let keep_cached = inner.downloaded_package.as_ref().is_some_and(|cached| {
                same_release_artifact(
                    &cached.info.version,
                    &cached.update.signature,
                    &cached.update.download_url,
                    &info.version,
                    &update.signature,
                    &update.download_url,
                )
            });
            if keep_cached {
                if let Some(cached) = inner.downloaded_package.as_mut() {
                    cached.info = info.clone();
                }
                inner.available_update = Some(update);
                inner.available_info = Some(info.clone());
                inner.allow_loopback_http = is_loopback_test;
                let status = inner.advance(&app, UpdateSnapshot::ReadyToInstall { info });
                drop(inner);
                let _ = app.emit("app-update-state", &status);
                return Ok(status);
            }

            inner.available_update = Some(update);
            inner.available_info = Some(info.clone());
            inner.downloaded_package = None;
            inner.allow_loopback_http = is_loopback_test;
            let status = inner.advance(&app, UpdateSnapshot::Available { info, eligibility });
            drop(inner);
            let _ = app.emit("app-update-state", &status);
            Ok(status)
        }
        Ok(None) => {
            let mut inner = manager.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.check_generation != check_gen {
                return Ok(inner.current_status(&app));
            }
            let effective_manual = inner.pending_manual_check;
            inner.pending_manual_check = false;
            inner.available_update = None;
            inner.available_info = None;
            inner.downloaded_package = None;
            let snapshot = if effective_manual {
                UpdateSnapshot::UpToDate { manual: true }
            } else {
                UpdateSnapshot::Idle
            };
            let status = inner.advance(&app, snapshot);
            drop(inner);
            let _ = app.emit("app-update-state", &status);
            Ok(status)
        }
        Err(error) => {
            eprintln!("Update check failed: {error}");
            Ok(finish_check_error(
                &app,
                &manager,
                check_gen,
                previous,
                format_check_error(&error),
                RELEASES_LATEST_URL.into(),
            ))
        }
    }
}

fn finish_check_error(
    app: &AppHandle,
    manager: &UpdateManager,
    check_gen: u64,
    previous: UpdateSnapshot,
    message: String,
    release_url: String,
) -> UpdateStatus {
    let mut inner = manager.inner.lock().unwrap_or_else(|e| e.into_inner());
    if inner.check_generation != check_gen {
        return inner.current_status(app);
    }
    let effective_manual = inner.pending_manual_check;
    inner.pending_manual_check = false;
    let ready_info = inner
        .downloaded_package
        .as_ref()
        .map(|cached| cached.info.clone());
    let next = if effective_manual {
        UpdateSnapshot::Error {
            manual: true,
            stage: "check".into(),
            message,
            info: None,
            release_url,
            ready_info,
        }
    } else {
        // 后台静默复检失败时保留先前状态（例如已经发现的 Available）。
        previous
    };
    let status = inner.advance(app, next);
    drop(inner);
    let _ = app.emit("app-update-state", &status);
    status
}

#[tauri::command]
pub async fn download_update(
    app: AppHandle,
    manager: tauri::State<'_, UpdateManager>,
) -> Result<UpdateStatus, String> {
    if app.state::<DeleteGuard>().0.load(Ordering::SeqCst) {
        return Err("删除仍在进行，请完成后再更新。".into());
    }
    if app.state::<ConfigEditGuard>().0.load(Ordering::SeqCst) & 2 != 0 {
        return Err("配置操作仍在进行，请完成后再更新。".into());
    }

    let eligibility = preflight::inspect_current_target(has_configured_pubkey(&app));
    if !eligibility.can_in_app_update {
        return Err(eligibility
            .message
            .unwrap_or_else(|| "当前运行环境不支持应用内更新，请前往 GitHub 手动下载。".into()));
    }

    let (mut update, info, generation, initial) = {
        let mut inner = manager.inner.lock().unwrap_or_else(|e| e.into_inner());
        match &inner.snapshot {
            UpdateSnapshot::Downloading { .. }
            | UpdateSnapshot::ReadyToInstall { .. }
            | UpdateSnapshot::Installing { .. }
            | UpdateSnapshot::InstalledPendingRestart { .. } => {
                return Ok(inner.current_status(&app));
            }
            snapshot if !can_start_download_from(snapshot) => {
                return Err("当前状态不支持开始下载，请先完成更新检查。".into());
            }
            _ => {}
        }
        let Some(update) = inner.available_update.clone() else {
            return Err("当前没有可下载的新版本，请先检查更新。".into());
        };
        let Some(info) = inner.available_info.clone() else {
            return Err("当前没有可下载的新版本，请先检查更新。".into());
        };
        validate_download_url(&update.download_url, inner.allow_loopback_http)?;

        inner.check_generation = inner.check_generation.wrapping_add(1);
        inner.pending_manual_check = false;
        inner.download_generation = inner.download_generation.wrapping_add(1);
        let generation = inner.download_generation;
        if let Some(previous_task) = inner.download_task.take() {
            previous_task.abort();
        }
        inner.downloaded_package = None;
        let initial = inner.advance(
            &app,
            UpdateSnapshot::Downloading {
                info: info.clone(),
                downloaded_bytes: 0,
                total_bytes: None,
            },
        );
        (update, info, generation, initial)
    };

    update.timeout = Some(DOWNLOAD_TIMEOUT);
    let _ = app.emit("app-update-state", &initial);

    let task_app = app.clone();
    let task_info = info.clone();
    let handle = tauri::async_runtime::spawn(async move {
        let mut downloaded: u64 = 0;
        let mut last_emit = Instant::now() - PROGRESS_EMIT_INTERVAL;
        let result = update
            .download(
                |chunk_len, content_length| {
                    downloaded = downloaded.saturating_add(chunk_len as u64);
                    let reached_end = content_length.is_some_and(|total| downloaded >= total);
                    if !reached_end && last_emit.elapsed() < PROGRESS_EMIT_INTERVAL {
                        return;
                    }
                    last_emit = Instant::now();
                    let manager = task_app.state::<UpdateManager>();
                    let mut inner = manager.inner.lock().unwrap_or_else(|e| e.into_inner());
                    if inner.download_generation != generation {
                        return;
                    }
                    let status = inner.advance(
                        &task_app,
                        UpdateSnapshot::Downloading {
                            info: task_info.clone(),
                            downloaded_bytes: downloaded,
                            total_bytes: content_length,
                        },
                    );
                    drop(inner);
                    let _ = task_app.emit("app-update-state", &status);
                },
                || {},
            )
            .await;

        let manager = task_app.state::<UpdateManager>();
        let mut inner = manager.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.download_generation != generation {
            return;
        }
        inner.download_task = None;

        let next = match result {
            Ok(bytes) => {
                inner.downloaded_package = Some(DownloadedPackage {
                    update,
                    info: task_info.clone(),
                    bytes,
                });
                UpdateSnapshot::ReadyToInstall { info: task_info }
            }
            Err(error) => {
                eprintln!("Update download or signature verification failed: {error}");
                let (stage, message) = format_download_error(&error);
                UpdateSnapshot::Error {
                    manual: true,
                    stage: stage.into(),
                    message,
                    info: Some(task_info.clone()),
                    release_url: task_info.release_url,
                    ready_info: None,
                }
            }
        };
        let status = inner.advance(&task_app, next);
        drop(inner);
        let _ = task_app.emit("app-update-state", &status);
    });

    let mut inner = manager.inner.lock().unwrap_or_else(|e| e.into_inner());
    if inner.download_generation == generation
        && matches!(inner.snapshot, UpdateSnapshot::Downloading { .. })
    {
        inner.download_task = Some(handle);
    } else {
        handle.abort();
    }
    Ok(inner.current_status(&app))
}

#[tauri::command]
pub fn cancel_update_download(
    app: AppHandle,
    manager: tauri::State<'_, UpdateManager>,
) -> Result<UpdateStatus, String> {
    let pubkey_configured = has_configured_pubkey(&app);
    let mut inner = manager.inner.lock().unwrap_or_else(|e| e.into_inner());
    if !matches!(inner.snapshot, UpdateSnapshot::Downloading { .. }) {
        return Ok(inner.current_status(&app));
    }
    inner.check_generation = inner.check_generation.wrapping_add(1);
    inner.download_generation = inner.download_generation.wrapping_add(1);
    if let Some(task) = inner.download_task.take() {
        task.abort();
    }
    inner.downloaded_package = None;
    let next = match inner.available_info.clone() {
        Some(info) => UpdateSnapshot::Available {
            info,
            eligibility: preflight::inspect_current_target(pubkey_configured),
        },
        None => UpdateSnapshot::Idle,
    };
    let status = inner.advance(&app, next);
    drop(inner);
    let _ = app.emit("app-update-state", &status);
    Ok(status)
}

#[tauri::command]
pub async fn install_and_restart_update(
    app: AppHandle,
    manager: tauri::State<'_, UpdateManager>,
    discard_config_draft: bool,
) -> Result<(), String> {
    if app.state::<DeleteGuard>().0.load(Ordering::SeqCst) {
        return Err("删除仍在进行，请完成后再安装更新。".into());
    }
    let config_guard = app.state::<ConfigEditGuard>().0.load(Ordering::SeqCst);
    if config_guard & 2 != 0 {
        return Err("配置操作仍在进行，请完成后再安装更新。".into());
    }
    if config_guard & 1 != 0 && !discard_config_draft {
        return Err("配置页有未保存的修改，请先保存或确认放弃后再安装更新。".into());
    }

    let eligibility = preflight::inspect_current_target(has_configured_pubkey(&app));
    if !eligibility.can_in_app_update {
        return Err(eligibility
            .message
            .unwrap_or_else(|| "当前运行环境不支持应用内更新，请前往 GitHub 手动下载。".into()));
    }
    let target_app_path = eligibility
        .app_path
        .map(PathBuf::from)
        .ok_or_else(|| "无法定位已安装应用路径，请前往 GitHub 手动下载。".to_string())?;

    let (update, bytes, info, verifying_status) = {
        let mut inner = manager.inner.lock().unwrap_or_else(|e| e.into_inner());
        if matches!(inner.snapshot, UpdateSnapshot::Installing { .. }) {
            return Err("更新正在安装中，请稍候。".into());
        }
        if matches!(
            inner.snapshot,
            UpdateSnapshot::InstalledPendingRestart { .. }
        ) {
            return Err("新版本已完成替换安装，请直接重启或手动退出后重新打开应用。".into());
        }
        if !can_install_from(&inner.snapshot) {
            return Err("当前状态不可直接安装，请先完成更新下载。".into());
        }
        let Some(pkg) = inner.downloaded_package.take() else {
            return Err("更新包尚未下载就绪，请重新下载。".into());
        };
        inner.check_generation = inner.check_generation.wrapping_add(1);
        inner.pending_manual_check = false;
        let status = inner.advance(
            &app,
            UpdateSnapshot::Installing {
                info: pkg.info.clone(),
                stage: "verifying".into(),
            },
        );
        (pkg.update, pkg.bytes, pkg.info, status)
    };

    let install_guard_state = app.state::<UpdateInstallGuard>();
    let guard = InstallGuardLease::acquire(&install_guard_state.0);
    let _ = app.emit("app-update-state", &verifying_status);

    let expected_bundle_id = app.config().identifier.clone();
    let expected_version = info.version.clone();
    let verify_result = crate::run_backend(move || {
        verify::verify_archive_bundle(&bytes, &expected_bundle_id, &expected_version)?;
        Ok(bytes)
    })
    .await;

    let bytes = match verify_result {
        Ok(bytes) => bytes,
        Err(message) => {
            manager.set_and_emit(
                &app,
                UpdateSnapshot::Error {
                    manual: true,
                    stage: "verify".into(),
                    message: message.clone(),
                    info: Some(info.clone()),
                    release_url: info.release_url,
                    ready_info: None,
                },
            );
            return Err(message);
        }
    };

    manager.set_and_emit(
        &app,
        UpdateSnapshot::Installing {
            info: info.clone(),
            stage: "replacing".into(),
        },
    );

    // `update.install` 在需要管理员授权时会回调主线程执行 AppleScript，
    // 必须放在阻塞线程池中运行，避免阻塞主线程导致死锁。
    let install_result = crate::run_backend(move || {
        update.install(&bytes).map_err(|error| {
            eprintln!("Update install failed: {error}");
            format_install_error(&error)
        })
    })
    .await;

    if let Err(message) = install_result {
        manager.set_and_emit(
            &app,
            UpdateSnapshot::Error {
                manual: true,
                stage: "install".into(),
                message: message.clone(),
                info: Some(info.clone()),
                release_url: info.release_url,
                ready_info: None,
            },
        );
        return Err(message);
    }

    // 磁盘上的 .app 已替换完成：清理下载缓存并记住安装路径，此后禁止再引导重新下载。
    let restarting_status = {
        let mut inner = manager.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.available_update = None;
        inner.available_info = Some(info.clone());
        inner.downloaded_package = None;
        inner.installed_app_path = Some(target_app_path.clone());
        inner.advance(
            &app,
            UpdateSnapshot::Installing {
                info: info.clone(),
                stage: "restarting".into(),
            },
        )
    };
    let _ = app.emit("app-update-state", &restarting_status);

    // 同步等待进程内用量采集线程退出（最多 3 秒），尽量让 SQLite 事务干净落盘。
    let stop_app = app.clone();
    let stopped_cleanly = crate::run_backend(move || {
        Ok(stop_app
            .state::<crate::usage::collector::Desktop>()
            .stop_and_wait(COLLECTOR_STOP_TIMEOUT))
    })
    .await
    .unwrap_or(false);
    if !stopped_cleanly {
        eprintln!(
            "Timed out waiting {}s for desktop usage collector to stop before relaunch",
            COLLECTOR_STOP_TIMEOUT.as_secs()
        );
    }

    if let Err(message) = relaunch::spawn_relaunch_after_exit(&target_app_path, std::process::id())
    {
        manager.set_and_emit(
            &app,
            UpdateSnapshot::InstalledPendingRestart {
                info,
                message: message.clone(),
            },
        );
        return Err(message);
    }

    app.state::<ConfigEditGuard>().0.store(0, Ordering::SeqCst);
    guard.release_for_exit();
    app.exit(0);
    Ok(())
}

/// 当 `.app` 已成功替换但自动重启辅助进程启动失败时，仅重试拉起新版或退出应用，不重新下载；
/// 依然遵守删除锁、配置操作锁与未保存草稿保护，防止收起弹窗后新编辑的配置丢失。
#[tauri::command]
pub fn relaunch_installed_update(
    app: AppHandle,
    manager: tauri::State<'_, UpdateManager>,
    quit_only: bool,
    discard_config_draft: bool,
) -> Result<(), String> {
    if app.state::<DeleteGuard>().0.load(Ordering::SeqCst) {
        return Err("删除仍在进行，请完成后再重启或退出应用。".into());
    }
    let config_guard = app.state::<ConfigEditGuard>().0.load(Ordering::SeqCst);
    if config_guard & 2 != 0 {
        return Err("配置操作仍在进行，请完成后再重启或退出应用。".into());
    }
    if config_guard & 1 != 0 && !discard_config_draft {
        return Err("配置页有未保存的修改，请先保存或确认放弃后再重启或退出应用。".into());
    }

    let (info, app_path) = {
        let inner = manager.inner.lock().unwrap_or_else(|e| e.into_inner());
        let UpdateSnapshot::InstalledPendingRestart { info, .. } = &inner.snapshot else {
            return Err("当前不处于等待重启的已安装状态。".into());
        };
        (info.clone(), inner.installed_app_path.clone())
    };

    if !quit_only {
        let target = app_path
            .ok_or_else(|| "无法定位已安装应用路径，请手动退出后重新打开应用。".to_string())?;
        if let Err(message) = relaunch::spawn_relaunch_after_exit(&target, std::process::id()) {
            manager.set_and_emit(
                &app,
                UpdateSnapshot::InstalledPendingRestart {
                    info,
                    message: message.clone(),
                },
            );
            return Err(message);
        }
    }

    app.state::<ConfigEditGuard>().0.store(0, Ordering::SeqCst);
    app.state::<UpdateInstallGuard>()
        .0
        .store(false, Ordering::SeqCst);
    app.exit(0);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_info(version: &str) -> UpdateInfo {
        UpdateInfo {
            current_version: "0.1.41".into(),
            version: version.into(),
            pub_date: Some("2026-12-12T08:00:00Z".into()),
            notes: "## Release".into(),
            release_url: format!("https://github.com/yk-liang/agent-session-manager/releases/tag/v{version}"),
        }
    }

    #[test]
    fn test_endpoint_override_allows_only_loopback_without_credentials() {
        assert!(parse_test_endpoint("http://127.0.0.1:8787/latest.json").is_some());
        assert!(parse_test_endpoint("http://localhost:9000/latest.json").is_some());
        assert!(parse_test_endpoint("https://[::1]:8443/latest.json").is_some());
        assert!(parse_test_endpoint("https://example.com/latest.json").is_none());
        assert!(parse_test_endpoint("http://192.168.1.2/latest.json").is_none());
        assert!(parse_test_endpoint("http://user:pass@127.0.0.1:8787/latest.json").is_none());
        assert!(parse_test_endpoint("file:///tmp/latest.json").is_none());
        assert!(parse_test_endpoint("").is_none());
    }

    #[test]
    fn download_url_enforces_https_in_production_and_loopback_only_in_test_mode() {
        let https_url = Url::parse("https://github.com/yk-liang/agent-session-manager/releases/download/v0.1.42/app.tar.gz").unwrap();
        let http_remote = Url::parse("http://example.com/app.tar.gz").unwrap();
        let http_local = Url::parse("http://127.0.0.1:8787/app.tar.gz").unwrap();
        let https_local = Url::parse("https://localhost:8443/app.tar.gz").unwrap();
        let cred_local = Url::parse("http://user:pass@127.0.0.1:8787/app.tar.gz").unwrap();

        assert!(validate_download_url(&https_url, false).is_ok());
        assert!(validate_download_url(&http_remote, false).is_err());
        assert!(validate_download_url(&http_local, false).is_err());

        // 回环演练模式下首跳同样严禁指向任何非回环或带凭据地址（即使使用 HTTPS）。
        assert!(validate_download_url(&http_local, true).is_ok());
        assert!(validate_download_url(&https_local, true).is_ok());
        assert!(validate_download_url(&https_url, true).is_err());
        assert!(validate_download_url(&http_remote, true).is_err());
        assert!(validate_download_url(&cred_local, true).is_err());
    }

    #[test]
    fn same_release_artifact_requires_matching_version_signature_and_url() {
        let url_a = Url::parse("https://github.com/yk-liang/agent-session-manager/releases/download/v0.1.42/app.tar.gz").unwrap();
        let url_b = Url::parse("https://github.com/yk-liang/agent-session-manager/releases/download/v0.1.42/app-v2.tar.gz").unwrap();

        assert!(same_release_artifact("0.1.42", "sigA", &url_a, "0.1.42", "sigA", &url_a));
        assert!(!same_release_artifact("0.1.42", "sigA", &url_a, "0.1.42", "sigB", &url_a));
        assert!(!same_release_artifact("0.1.42", "sigA", &url_a, "0.1.42", "sigA", &url_b));
        assert!(!same_release_artifact("0.1.42", "sigA", &url_a, "0.1.43", "sigA", &url_a));
    }

    #[test]
    fn version_comparator_accepts_only_strictly_newer_stable_versions() {
        let current = Version::parse("0.1.41").unwrap();
        assert!(is_stable_newer_version(&current, &Version::parse("0.1.42").unwrap()));
        assert!(!is_stable_newer_version(&current, &Version::parse("0.1.41").unwrap()));
        assert!(!is_stable_newer_version(&current, &Version::parse("0.1.40").unwrap()));
        assert!(!is_stable_newer_version(&current, &Version::parse("0.1.42-beta.1").unwrap()));
        assert!(!is_stable_newer_version(&current, &Version::parse("0.2.0-rc.1").unwrap()));
    }

    #[test]
    fn install_guard_lease_resets_flag_on_drop_and_release() {
        let flag = AtomicBool::new(false);
        {
            let _lease = InstallGuardLease::acquire(&flag);
            assert!(flag.load(Ordering::SeqCst));
        }
        assert!(!flag.load(Ordering::SeqCst));

        let lease = InstallGuardLease::acquire(&flag);
        assert!(flag.load(Ordering::SeqCst));
        lease.release_for_exit();
        assert!(!flag.load(Ordering::SeqCst));
    }

    #[test]
    fn serializes_every_snapshot_variant_with_camel_case_fields() {
        let info = sample_info("0.1.42");
        let downloading = serde_json::to_value(UpdateStatus {
            seq: 7,
            current_version: "0.1.41".into(),
            snapshot: UpdateSnapshot::Downloading {
                info: info.clone(),
                downloaded_bytes: 450,
                total_bytes: Some(1000),
            },
        })
        .unwrap();
        assert_eq!(downloading["seq"], 7);
        assert_eq!(downloading["currentVersion"], "0.1.41");
        assert_eq!(downloading["phase"], "downloading");
        assert_eq!(downloading["downloadedBytes"], 450);
        assert_eq!(downloading["totalBytes"], 1000);
        assert!(downloading.get("downloaded_bytes").is_none());
        assert!(downloading.get("total_bytes").is_none());

        let error = serde_json::to_value(UpdateStatus {
            seq: 8,
            current_version: "0.1.41".into(),
            snapshot: UpdateSnapshot::Error {
                manual: true,
                stage: "check".into(),
                message: "boom".into(),
                info: None,
                release_url: RELEASES_LATEST_URL.into(),
                ready_info: Some(info.clone()),
            },
        })
        .unwrap();
        assert_eq!(error["seq"], 8);
        assert_eq!(error["phase"], "error");
        assert_eq!(error["releaseUrl"], RELEASES_LATEST_URL);
        assert_eq!(error["readyInfo"]["version"], "0.1.42");
        assert!(error.get("release_url").is_none());
        assert!(error.get("ready_info").is_none());

        let pending = serde_json::to_value(UpdateStatus {
            seq: 9,
            current_version: "0.1.41".into(),
            snapshot: UpdateSnapshot::InstalledPendingRestart {
                info,
                message: "reopen manually".into(),
            },
        })
        .unwrap();
        assert_eq!(pending["seq"], 9);
        assert_eq!(pending["phase"], "installedPendingRestart");
        assert_eq!(pending["message"], "reopen manually");
    }

    #[test]
    fn enforces_legal_starting_states_for_download_and_install() {
        let info = sample_info("0.1.42");
        let eligibility = UpdateEligibility {
            can_in_app_update: true,
            reason: "writable".into(),
            app_path: Some("/Applications/Agent Session Manager.app".into()),
            message: None,
        };
        assert!(!can_start_download_from(&UpdateSnapshot::Idle));
        assert!(!can_start_download_from(&UpdateSnapshot::Checking { manual: true }));
        assert!(!can_start_download_from(&UpdateSnapshot::UpToDate { manual: true }));
        assert!(!can_start_download_from(&UpdateSnapshot::InstalledPendingRestart {
            info: info.clone(),
            message: "reopen".into(),
        }));
        assert!(can_start_download_from(&UpdateSnapshot::Available {
            info: info.clone(),
            eligibility,
        }));
        assert!(can_start_download_from(&UpdateSnapshot::Error {
            manual: true,
            stage: "download".into(),
            message: "err".into(),
            info: Some(info.clone()),
            release_url: RELEASES_LATEST_URL.into(),
            ready_info: None,
        }));
        assert!(!can_start_download_from(&UpdateSnapshot::Error {
            manual: true,
            stage: "check".into(),
            message: "err".into(),
            info: None,
            release_url: RELEASES_LATEST_URL.into(),
            ready_info: None,
        }));

        assert!(!can_install_from(&UpdateSnapshot::Idle));
        assert!(!can_install_from(&UpdateSnapshot::Checking { manual: true }));
        assert!(can_install_from(&UpdateSnapshot::ReadyToInstall { info: info.clone() }));
        assert!(can_install_from(&UpdateSnapshot::Error {
            manual: true,
            stage: "check".into(),
            message: "offline".into(),
            info: None,
            release_url: RELEASES_LATEST_URL.into(),
            ready_info: Some(info),
        }));
        assert!(!can_install_from(&UpdateSnapshot::Error {
            manual: true,
            stage: "check".into(),
            message: "offline".into(),
            info: None,
            release_url: RELEASES_LATEST_URL.into(),
            ready_info: None,
        }));
    }
}
