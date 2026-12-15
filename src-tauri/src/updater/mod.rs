//! 应用内更新控制面与 Tauri 命令入口。

pub mod preflight;
mod relaunch;
pub mod state;
mod verify;

use crate::{ConfigEditGuard, DeleteGuard};
use semver::Version;
use state::{
    artifact_id, CheckBegin, CheckResult, CheckSource, DownloadBegin, InstallStage, TaskErrorStage,
    UpdateCandidate, UpdateInfo, UpdateState, UpdateStore,
};
use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex,
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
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

/// 供 `scripts/rehearse-update.mjs` 执行的端到端真包演练核心。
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

#[derive(Default)]
pub struct UpdateInstallGuard(pub AtomicBool);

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

#[derive(Default)]
struct ManagerInner {
    store: UpdateStore<Update>,
    download_task: Option<tauri::async_runtime::JoinHandle<()>>,
}

#[derive(Default)]
pub struct UpdateManager {
    inner: Mutex<ManagerInner>,
}

impl UpdateManager {
    pub fn current_state(&self, app: &AppHandle) -> UpdateState {
        let version = current_version(app);
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.store.snapshot(&version)
    }

    fn emit(&self, app: &AppHandle, state: &UpdateState) {
        let _ = app.emit("app-update-state", state);
    }

    fn finish_check(
        &self,
        app: &AppHandle,
        generation: u64,
        result: CheckResult<Update>,
    ) -> UpdateState {
        let version = current_version(app);
        let checked_at = now_unix_ms();
        let (state, emitted) = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            match inner
                .store
                .finish_check(&version, generation, result, checked_at)
            {
                Some(state) => (state, true),
                None => (inner.store.snapshot(&version), false),
            }
        };
        if emitted {
            self.emit(app, &state);
        }
        state
    }
}

fn current_version(app: &AppHandle) -> String {
    app.package_info().version.to_string()
}

fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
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

pub(crate) fn parse_test_endpoint(raw: &str) -> Option<Url> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let parsed = Url::parse(trimmed).ok()?;
    is_safe_loopback_url(&parsed).then_some(parsed)
}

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
                attempt.error(
                    "loopback update mode forbids redirecting to non-loopback or credentialed URL",
                )
            }
        }))
    } else {
        builder.https_only(true)
    }
}

pub(crate) fn validate_download_url(url: &Url, is_loopback_test: bool) -> Result<(), String> {
    if is_loopback_test {
        if is_safe_loopback_url(url) {
            return Ok(());
        }
        eprintln!(
            "Rejected non-loopback or credentialed update download URL in loopback rehearsal mode: {url}"
        );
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

fn format_download_error(error: &tauri_plugin_updater::Error) -> (TaskErrorStage, String) {
    match error {
        tauri_plugin_updater::Error::Minisign(_)
        | tauri_plugin_updater::Error::Base64(_)
        | tauri_plugin_updater::Error::SignatureUtf8(_)
        | tauri_plugin_updater::Error::MissingSignedVersion
        | tauri_plugin_updater::Error::SignedVersionMismatch { .. } => (
            TaskErrorStage::Verify,
            "更新包签名校验未通过，已自动放弃安装，原有应用未受影响。".into(),
        ),
        tauri_plugin_updater::Error::Reqwest(err) if err.is_timeout() => (
            TaskErrorStage::Download,
            "下载更新超时，请检查网络或代理设置后重试。".into(),
        ),
        _ => (
            TaskErrorStage::Download,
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
pub fn get_update_state(app: AppHandle, manager: tauri::State<'_, UpdateManager>) -> UpdateState {
    manager.current_state(&app)
}

#[tauri::command]
pub async fn check_for_update(
    app: AppHandle,
    manager: tauri::State<'_, UpdateManager>,
    source: CheckSource,
) -> Result<UpdateState, String> {
    let version = current_version(&app);
    let check_gen = {
        let mut inner = manager.inner.lock().unwrap_or_else(|e| e.into_inner());
        match inner.store.begin_check(&version, source) {
            CheckBegin::Started { generation, state } => {
                drop(inner);
                manager.emit(&app, &state);
                generation
            }
            CheckBegin::Coalesced { state, upgraded } => {
                drop(inner);
                if upgraded {
                    manager.emit(&app, &state);
                }
                return Ok(state);
            }
            CheckBegin::Skipped(state) => return Ok(state),
        }
    };

    let (endpoint, is_loopback_test) = resolve_manifest_endpoint();
    let mut builder = app
        .updater_builder()
        .timeout(CHECK_TIMEOUT)
        .configure_client(move |client| configure_http_client(client, is_loopback_test))
        .version_comparator(|current, release| is_stable_newer_version(&current, &release.version));
    if is_loopback_test {
        builder = builder.no_proxy();
    }

    let result = match builder.endpoints(vec![endpoint]).and_then(|b| b.build()) {
        Err(error) => {
            eprintln!("Failed to initialize updater client: {error}");
            CheckResult::Error {
                message: "更新组件初始化失败，请稍后重试或前往 GitHub 手动下载。".into(),
                release_url: RELEASES_LATEST_URL.into(),
            }
        }
        Ok(updater) => match updater.check().await {
            Ok(Some(update)) => match validate_download_url(&update.download_url, is_loopback_test)
            {
                Err(message) => CheckResult::Error {
                    message,
                    release_url: release_url_for(&update.version),
                },
                Ok(()) => {
                    let info = UpdateInfo {
                        artifact_id: artifact_id(
                            &update.version,
                            &update.signature,
                            update.download_url.as_str(),
                        ),
                        current_version: update.current_version.clone(),
                        version: update.version.clone(),
                        pub_date: update.date.map(|d| d.to_string()),
                        notes: update.body.clone().unwrap_or_default(),
                        release_url: release_url_for(&update.version),
                    };
                    let candidate = UpdateCandidate {
                        info,
                        eligibility: preflight::inspect_current_target(has_configured_pubkey(&app)),
                    };
                    CheckResult::Available {
                        candidate,
                        payload: update,
                        allow_loopback_http: is_loopback_test,
                    }
                }
            },
            Ok(None) => CheckResult::UpToDate,
            Err(error) => {
                eprintln!("Update check failed: {error}");
                CheckResult::Error {
                    message: format_check_error(&error),
                    release_url: RELEASES_LATEST_URL.into(),
                }
            }
        },
    };

    Ok(manager.finish_check(&app, check_gen, result))
}

#[tauri::command]
pub async fn download_update(
    app: AppHandle,
    manager: tauri::State<'_, UpdateManager>,
    artifact_id: String,
    replace_ready_artifact_id: Option<String>,
) -> Result<UpdateState, String> {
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

    let version = current_version(&app);
    let (mut update, info, task_id, initial) = {
        let mut inner = manager.inner.lock().unwrap_or_else(|e| e.into_inner());
        let begun = inner.store.begin_download(
            &version,
            &artifact_id,
            replace_ready_artifact_id.as_deref(),
            |payload, allow_loopback| validate_download_url(&payload.download_url, allow_loopback),
        )?;
        match begun {
            DownloadBegin::AlreadyActive(state) => return Ok(state),
            DownloadBegin::Started {
                task_id,
                payload,
                info,
                state,
            } => {
                if let Some(previous_task) = inner.download_task.take() {
                    previous_task.abort();
                }
                (payload, info, task_id, state)
            }
        }
    };

    update.timeout = Some(DOWNLOAD_TIMEOUT);
    manager.emit(&app, &initial);

    let task_app = app.clone();
    let task_version = version.clone();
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
                    let state = {
                        let mut inner = manager.inner.lock().unwrap_or_else(|e| e.into_inner());
                        inner.store.update_download_progress(
                            &task_version,
                            task_id,
                            downloaded,
                            content_length,
                        )
                    };
                    if let Some(state) = state {
                        manager.emit(&task_app, &state);
                    }
                },
                || {},
            )
            .await;

        let manager = task_app.state::<UpdateManager>();
        let state = {
            let mut inner = manager.inner.lock().unwrap_or_else(|e| e.into_inner());
            if !inner.store.is_active_download(task_id) {
                return;
            }
            inner.download_task = None;
            match result {
                Ok(bytes) => {
                    inner
                        .store
                        .finish_download_ok(&task_version, task_id, update, task_info, bytes)
                }
                Err(error) => {
                    eprintln!("Update download or signature verification failed: {error}");
                    let (stage, message) = format_download_error(&error);
                    inner.store.finish_download_err(
                        &task_version,
                        task_id,
                        stage,
                        task_info,
                        message,
                    )
                }
            }
        };
        if let Some(state) = state {
            manager.emit(&task_app, &state);
        }
    });

    let mut inner = manager.inner.lock().unwrap_or_else(|e| e.into_inner());
    if inner.store.is_active_download(task_id) {
        inner.download_task = Some(handle);
    } else {
        handle.abort();
    }
    Ok(inner.store.snapshot(&version))
}

#[tauri::command]
pub fn cancel_update_download(
    app: AppHandle,
    manager: tauri::State<'_, UpdateManager>,
    task_id: u64,
) -> Result<UpdateState, String> {
    let version = current_version(&app);
    let eligibility = preflight::inspect_current_target(has_configured_pubkey(&app));
    let (state, emitted) = {
        let mut inner = manager.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(state) = inner
            .store
            .cancel_download(&version, task_id, Some(eligibility))
        {
            if let Some(task) = inner.download_task.take() {
                task.abort();
            }
            (state, true)
        } else {
            (inner.store.snapshot(&version), false)
        }
    };
    if emitted {
        manager.emit(&app, &state);
    }
    Ok(state)
}

#[tauri::command]
pub fn discard_ready_update(
    app: AppHandle,
    manager: tauri::State<'_, UpdateManager>,
    artifact_id: String,
) -> Result<UpdateState, String> {
    let version = current_version(&app);
    let state = {
        let mut inner = manager.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.store.discard_ready(&version, &artifact_id)?
    };
    manager.emit(&app, &state);
    Ok(state)
}

#[tauri::command]
pub async fn install_and_restart_update(
    app: AppHandle,
    manager: tauri::State<'_, UpdateManager>,
    artifact_id: String,
    discard_config_draft: bool,
) -> Result<UpdateState, String> {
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

    let version = current_version(&app);
    let (pkg, verifying_state) = {
        let mut inner = manager.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.store.begin_install(&version, &artifact_id)?
    };
    let update = pkg.payload;
    let bytes = pkg.bytes;
    let info = pkg.info;

    let install_guard_state = app.state::<UpdateInstallGuard>();
    let guard = InstallGuardLease::acquire(&install_guard_state.0);
    manager.emit(&app, &verifying_state);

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
            let failed = {
                let mut inner = manager.inner.lock().unwrap_or_else(|e| e.into_inner());
                inner
                    .store
                    .fail_install(&version, TaskErrorStage::Verify, info, message)
            };
            manager.emit(&app, &failed);
            return Ok(failed);
        }
    };

    let replacing = {
        let mut inner = manager.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner
            .store
            .set_install_stage(&version, info.clone(), InstallStage::Replacing)
    };
    manager.emit(&app, &replacing);

    // `update.install` 申请管理员权限时会回调主线程执行 AppleScript，必须放在阻塞线程池中执行。
    let install_result = crate::run_backend(move || {
        update.install(&bytes).map_err(|error| {
            eprintln!("Update install failed: {error}");
            format_install_error(&error)
        })
    })
    .await;

    if let Err(message) = install_result {
        let failed = {
            let mut inner = manager.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner
                .store
                .fail_install(&version, TaskErrorStage::Install, info, message)
        };
        manager.emit(&app, &failed);
        return Ok(failed);
    }

    let restarting = {
        let mut inner = manager.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner
            .store
            .mark_replaced_restarting(&version, info.clone(), target_app_path.clone())
    };
    manager.emit(&app, &restarting);

    let stop_app = app.clone();
    let stopped_cleanly = crate::run_backend(move || {
        Ok(stop_app
            .state::<crate::BackendRouter>()
            .stop_local_and_wait(COLLECTOR_STOP_TIMEOUT))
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
        let pending = {
            let mut inner = manager.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.store.mark_pending_restart(&version, info, message)
        };
        manager.emit(&app, &pending);
        return Ok(pending);
    }

    app.state::<ConfigEditGuard>().0.store(0, Ordering::SeqCst);
    guard.release_for_exit();
    app.exit(0);
    Ok(restarting)
}

#[tauri::command]
pub fn relaunch_installed_update(
    app: AppHandle,
    manager: tauri::State<'_, UpdateManager>,
    quit_only: bool,
    discard_config_draft: bool,
) -> Result<UpdateState, String> {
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

    let version = current_version(&app);
    let (info, app_path, snapshot) = {
        let inner = manager.inner.lock().unwrap_or_else(|e| e.into_inner());
        let (info, app_path) = inner.store.relaunch_target()?;
        (info, app_path, inner.store.snapshot(&version))
    };

    if !quit_only {
        let target = app_path
            .ok_or_else(|| "无法定位已安装应用路径，请手动退出后重新打开应用。".to_string())?;
        if let Err(message) = relaunch::spawn_relaunch_after_exit(&target, std::process::id()) {
            let pending = {
                let mut inner = manager.inner.lock().unwrap_or_else(|e| e.into_inner());
                inner.store.mark_pending_restart(&version, info, message)
            };
            manager.emit(&app, &pending);
            return Ok(pending);
        }
    }

    app.state::<ConfigEditGuard>().0.store(0, Ordering::SeqCst);
    app.state::<UpdateInstallGuard>()
        .0
        .store(false, Ordering::SeqCst);
    app.exit(0);
    Ok(snapshot)
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let https_url = Url::parse(
            "https://github.com/yk-liang/agent-session-manager/releases/download/v0.1.42/app.tar.gz",
        )
        .unwrap();
        let http_remote = Url::parse("http://example.com/app.tar.gz").unwrap();
        let http_local = Url::parse("http://127.0.0.1:8787/app.tar.gz").unwrap();
        let https_local = Url::parse("https://localhost:8443/app.tar.gz").unwrap();
        let cred_local = Url::parse("http://user:pass@127.0.0.1:8787/app.tar.gz").unwrap();

        assert!(validate_download_url(&https_url, false).is_ok());
        assert!(validate_download_url(&http_remote, false).is_err());
        assert!(validate_download_url(&http_local, false).is_err());

        assert!(validate_download_url(&http_local, true).is_ok());
        assert!(validate_download_url(&https_local, true).is_ok());
        assert!(validate_download_url(&https_url, true).is_err());
        assert!(validate_download_url(&http_remote, true).is_err());
        assert!(validate_download_url(&cred_local, true).is_err());
    }

    #[test]
    fn version_comparator_accepts_only_strictly_newer_stable_versions() {
        let current = Version::parse("0.1.41").unwrap();
        assert!(is_stable_newer_version(
            &current,
            &Version::parse("0.1.42").unwrap()
        ));
        assert!(!is_stable_newer_version(
            &current,
            &Version::parse("0.1.41").unwrap()
        ));
        assert!(!is_stable_newer_version(
            &current,
            &Version::parse("0.1.40").unwrap()
        ));
        assert!(!is_stable_newer_version(
            &current,
            &Version::parse("0.1.42-beta.1").unwrap()
        ));
        assert!(!is_stable_newer_version(
            &current,
            &Version::parse("0.2.0-rc.1").unwrap()
        ));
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
}
