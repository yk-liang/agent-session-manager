use super::preflight::UpdateEligibility;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::PathBuf;

pub fn artifact_id(version: &str, signature: &str, download_url: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(version.as_bytes());
    hasher.update([0]);
    hasher.update(signature.as_bytes());
    hasher.update([0]);
    hasher.update(download_url.as_bytes());
    format!("{:x}", hasher.finalize())
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct UpdateInfo {
    pub artifact_id: String,
    pub current_version: String,
    pub version: String,
    pub pub_date: Option<String>,
    pub notes: String,
    pub release_url: String,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct UpdateCandidate {
    pub info: UpdateInfo,
    pub eligibility: UpdateEligibility,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "camelCase")]
pub enum CheckSource {
    Auto,
    Settings,
    Menu,
}

#[derive(Clone, Debug, Default, Serialize, PartialEq, Eq)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum CheckOutcome {
    #[default]
    Idle,
    UpToDate,
    Available,
    Error {
        message: String,
        release_url: String,
    },
}

#[derive(Clone, Debug, Default, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CheckState {
    pub id: u64,
    pub in_flight: bool,
    pub source: Option<CheckSource>,
    pub checked_at: Option<u64>,
    pub outcome: CheckOutcome,
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum InstallStage {
    Verifying,
    Replacing,
    Restarting,
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum TaskErrorStage {
    Download,
    Verify,
    Install,
}

#[derive(Clone, Debug, Default, Serialize, PartialEq, Eq)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum UpdateTask {
    #[default]
    Idle,
    Downloading {
        task_id: u64,
        info: UpdateInfo,
        downloaded_bytes: u64,
        total_bytes: Option<u64>,
    },
    Ready {
        info: UpdateInfo,
    },
    Installing {
        info: UpdateInfo,
        stage: InstallStage,
    },
    InstalledPendingRestart {
        info: UpdateInfo,
        message: String,
    },
    Error {
        stage: TaskErrorStage,
        info: UpdateInfo,
        message: String,
    },
}

impl UpdateTask {
    pub fn blocks_check(&self) -> bool {
        matches!(
            self,
            Self::Downloading { .. }
                | Self::Installing { .. }
                | Self::InstalledPendingRestart { .. }
        )
    }
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct UpdateState {
    pub seq: u64,
    pub current_version: String,
    pub check: CheckState,
    pub candidate: Option<UpdateCandidate>,
    pub task: UpdateTask,
}

pub struct DownloadedPackage<P> {
    pub payload: P,
    pub info: UpdateInfo,
    pub bytes: Vec<u8>,
}

pub enum CheckBegin {
    Started { generation: u64, state: UpdateState },
    Coalesced { state: UpdateState, upgraded: bool },
    Skipped(UpdateState),
}

pub enum CheckResult<P> {
    Available {
        candidate: UpdateCandidate,
        payload: P,
        allow_loopback_http: bool,
    },
    UpToDate,
    Error {
        message: String,
        release_url: String,
    },
}

pub enum DownloadBegin<P> {
    AlreadyActive(UpdateState),
    Started {
        task_id: u64,
        payload: P,
        info: UpdateInfo,
        state: UpdateState,
    },
}

pub struct UpdateStore<P> {
    seq: u64,
    check: CheckState,
    candidate: Option<UpdateCandidate>,
    available_payload: Option<P>,
    task: UpdateTask,
    downloaded_package: Option<DownloadedPackage<P>>,
    installed_app_path: Option<PathBuf>,
    check_generation: u64,
    download_generation: u64,
    completed_source: Option<CheckSource>,
    pub allow_loopback_http: bool,
}

impl<P> Default for UpdateStore<P> {
    fn default() -> Self {
        Self {
            seq: 0,
            check: CheckState::default(),
            candidate: None,
            available_payload: None,
            task: UpdateTask::Idle,
            downloaded_package: None,
            installed_app_path: None,
            check_generation: 0,
            download_generation: 0,
            completed_source: None,
            allow_loopback_http: false,
        }
    }
}

impl<P> UpdateStore<P> {
    pub fn snapshot(&self, current_version: &str) -> UpdateState {
        UpdateState {
            seq: self.seq,
            current_version: current_version.to_string(),
            check: self.check.clone(),
            candidate: self.candidate.clone(),
            task: self.task.clone(),
        }
    }

    fn advance(&mut self, current_version: &str) -> UpdateState {
        self.seq = self.seq.saturating_add(1);
        self.snapshot(current_version)
    }

    fn invalidate_in_flight_check(&mut self) {
        if self.check.in_flight {
            self.check_generation = self.check_generation.wrapping_add(1);
            self.check.in_flight = false;
            self.check.source = self.completed_source;
        }
    }

    pub fn begin_check(&mut self, current_version: &str, source: CheckSource) -> CheckBegin {
        if self.task.blocks_check()
            || (matches!(self.task, UpdateTask::Ready { .. }) && source == CheckSource::Auto)
        {
            return CheckBegin::Skipped(self.snapshot(current_version));
        }
        if self.check.in_flight {
            if self.check.source.map_or(true, |current| source > current) {
                self.check.source = Some(source);
                let state = self.advance(current_version);
                return CheckBegin::Coalesced {
                    state,
                    upgraded: true,
                };
            }
            return CheckBegin::Coalesced {
                state: self.snapshot(current_version),
                upgraded: false,
            };
        }

        self.check_generation = self.check_generation.wrapping_add(1);
        self.check.in_flight = true;
        self.check.source = Some(source);
        CheckBegin::Started {
            generation: self.check_generation,
            state: self.advance(current_version),
        }
    }

    pub fn finish_check(
        &mut self,
        current_version: &str,
        generation: u64,
        result: CheckResult<P>,
        checked_at: u64,
    ) -> Option<UpdateState> {
        if !self.check.in_flight || self.check_generation != generation || self.task.blocks_check()
        {
            return None;
        }

        let source = self.check.source;
        match result {
            CheckResult::Available {
                candidate,
                payload,
                allow_loopback_http,
            } => {
                self.record_check_outcome(CheckOutcome::Available, checked_at);
                let new_info = candidate.info.clone();
                self.candidate = Some(candidate);
                self.available_payload = Some(payload);
                self.allow_loopback_http = allow_loopback_http;

                match &mut self.task {
                    UpdateTask::Ready { info } if info.artifact_id == new_info.artifact_id => {
                        *info = new_info.clone();
                        if let Some(pkg) = self.downloaded_package.as_mut() {
                            pkg.info = new_info;
                        }
                    }
                    UpdateTask::Error { info, .. } if info.artifact_id != new_info.artifact_id => {
                        self.task = UpdateTask::Idle;
                    }
                    _ => {}
                }
            }
            CheckResult::UpToDate => {
                self.record_check_outcome(CheckOutcome::UpToDate, checked_at);
                self.candidate = None;
                self.available_payload = None;
                if matches!(self.task, UpdateTask::Error { .. }) {
                    self.task = UpdateTask::Idle;
                }
            }
            CheckResult::Error {
                message,
                release_url,
            } => {
                // 静默自动检查失败不覆盖之前的手动检查结果，也不清空已有版本或就绪包。
                if source == Some(CheckSource::Auto) {
                    self.check.in_flight = false;
                    self.check.source = self.completed_source;
                } else {
                    self.record_check_outcome(
                        CheckOutcome::Error {
                            message,
                            release_url,
                        },
                        checked_at,
                    );
                }
            }
        }

        Some(self.advance(current_version))
    }

    fn record_check_outcome(&mut self, outcome: CheckOutcome, checked_at: u64) {
        self.check.in_flight = false;
        self.check.id = self.check.id.saturating_add(1);
        self.check.checked_at = Some(checked_at);
        self.check.outcome = outcome;
        self.completed_source = self.check.source;
    }

    pub fn begin_download<F>(
        &mut self,
        current_version: &str,
        target_artifact_id: &str,
        replace_ready_artifact_id: Option<&str>,
        validate_payload: F,
    ) -> Result<DownloadBegin<P>, String>
    where
        P: Clone,
        F: FnOnce(&P, bool) -> Result<(), String>,
    {
        match &self.task {
            UpdateTask::Downloading { info, .. } => {
                if info.artifact_id == target_artifact_id {
                    return Ok(DownloadBegin::AlreadyActive(self.snapshot(current_version)));
                }
                return Err("已有其他版本的更新正在下载，请先取消后再切换。".into());
            }
            UpdateTask::Installing { .. } => {
                return Err("更新正在安装中，请稍候。".into());
            }
            UpdateTask::InstalledPendingRestart { .. } => {
                return Err("新版本已完成替换安装，请直接重启或手动退出后重新打开应用。".into());
            }
            UpdateTask::Ready { info } => {
                if info.artifact_id == target_artifact_id {
                    return Ok(DownloadBegin::AlreadyActive(self.snapshot(current_version)));
                }
                if replace_ready_artifact_id != Some(info.artifact_id.as_str()) {
                    return Err("已下载的安装包已变化，请确认后再决定是否替换。".into());
                }
            }
            UpdateTask::Idle | UpdateTask::Error { .. } => {
                if replace_ready_artifact_id.is_some() {
                    return Err("原已下载安装包不存在或已变化，请重新确认后再下载。".into());
                }
            }
        }

        let (Some(candidate), Some(payload)) =
            (self.candidate.as_ref(), self.available_payload.as_ref())
        else {
            return Err("当前没有可下载的新版本，请先检查更新。".into());
        };
        if candidate.info.artifact_id != target_artifact_id {
            return Err("目标更新版本已变化，请确认最新信息后再下载。".into());
        }
        validate_payload(payload, self.allow_loopback_http)?;

        let info = candidate.info.clone();
        let payload = payload.clone();
        self.invalidate_in_flight_check();
        self.download_generation = self.download_generation.wrapping_add(1);
        let task_id = self.download_generation;
        self.downloaded_package = None;
        self.task = UpdateTask::Downloading {
            task_id,
            info: info.clone(),
            downloaded_bytes: 0,
            total_bytes: None,
        };
        Ok(DownloadBegin::Started {
            task_id,
            payload,
            info,
            state: self.advance(current_version),
        })
    }

    pub fn update_download_progress(
        &mut self,
        current_version: &str,
        task_id: u64,
        downloaded_bytes: u64,
        total_bytes: Option<u64>,
    ) -> Option<UpdateState> {
        if self.download_generation != task_id {
            return None;
        }
        let UpdateTask::Downloading {
            downloaded_bytes: current_downloaded,
            total_bytes: current_total,
            ..
        } = &mut self.task
        else {
            return None;
        };
        *current_downloaded = downloaded_bytes;
        *current_total = total_bytes;
        Some(self.advance(current_version))
    }

    pub fn finish_download_ok(
        &mut self,
        current_version: &str,
        task_id: u64,
        payload: P,
        info: UpdateInfo,
        bytes: Vec<u8>,
    ) -> Option<UpdateState> {
        if !self.is_active_download(task_id) {
            return None;
        }
        self.downloaded_package = Some(DownloadedPackage {
            payload,
            info: info.clone(),
            bytes,
        });
        self.task = UpdateTask::Ready { info };
        Some(self.advance(current_version))
    }

    pub fn finish_download_err(
        &mut self,
        current_version: &str,
        task_id: u64,
        stage: TaskErrorStage,
        info: UpdateInfo,
        message: String,
    ) -> Option<UpdateState> {
        if !self.is_active_download(task_id) {
            return None;
        }
        self.task = UpdateTask::Error {
            stage,
            info,
            message,
        };
        Some(self.advance(current_version))
    }

    pub fn is_active_download(&self, task_id: u64) -> bool {
        self.download_generation == task_id && matches!(self.task, UpdateTask::Downloading { .. })
    }

    pub fn cancel_download(
        &mut self,
        current_version: &str,
        task_id: u64,
        refreshed_eligibility: Option<UpdateEligibility>,
    ) -> Option<UpdateState> {
        if !self.is_active_download(task_id) {
            return None;
        }
        self.download_generation = self.download_generation.wrapping_add(1);
        self.downloaded_package = None;
        self.task = UpdateTask::Idle;
        if let (Some(candidate), Some(eligibility)) =
            (self.candidate.as_mut(), refreshed_eligibility)
        {
            candidate.eligibility = eligibility;
        }
        Some(self.advance(current_version))
    }

    pub fn discard_ready(
        &mut self,
        current_version: &str,
        target_artifact_id: &str,
    ) -> Result<UpdateState, String> {
        let UpdateTask::Ready { info } = &self.task else {
            return Err("当前没有已下载待处理的安装包。".into());
        };
        if info.artifact_id != target_artifact_id {
            return Err("待放弃的安装包已变化，请确认后再操作。".into());
        }
        self.downloaded_package = None;
        self.task = UpdateTask::Idle;
        Ok(self.advance(current_version))
    }

    pub fn begin_install(
        &mut self,
        current_version: &str,
        target_artifact_id: &str,
    ) -> Result<(DownloadedPackage<P>, UpdateState), String> {
        match &self.task {
            UpdateTask::Installing { .. } => return Err("更新正在安装中，请稍候。".into()),
            UpdateTask::InstalledPendingRestart { .. } => {
                return Err("新版本已完成替换安装，请直接重启或手动退出后重新打开应用。".into());
            }
            UpdateTask::Ready { info } if info.artifact_id == target_artifact_id => {}
            UpdateTask::Ready { .. } => {
                return Err("待安装的更新包已变化，请确认后再安装。".into());
            }
            _ => return Err("当前状态不可直接安装，请先完成更新下载。".into()),
        }

        let Some(pkg) = self.downloaded_package.as_ref() else {
            return Err("更新包尚未下载就绪，请重新下载。".into());
        };
        if pkg.info.artifact_id != target_artifact_id {
            return Err("待安装的更新包已变化，请确认后再安装。".into());
        }

        let pkg = self.downloaded_package.take().expect("checked above");
        self.invalidate_in_flight_check();
        self.task = UpdateTask::Installing {
            info: pkg.info.clone(),
            stage: InstallStage::Verifying,
        };
        let state = self.advance(current_version);
        Ok((pkg, state))
    }

    pub fn set_install_stage(
        &mut self,
        current_version: &str,
        info: UpdateInfo,
        stage: InstallStage,
    ) -> UpdateState {
        self.task = UpdateTask::Installing { info, stage };
        self.advance(current_version)
    }

    pub fn mark_replaced_restarting(
        &mut self,
        current_version: &str,
        info: UpdateInfo,
        app_path: PathBuf,
    ) -> UpdateState {
        self.candidate = None;
        self.available_payload = None;
        self.downloaded_package = None;
        self.installed_app_path = Some(app_path);
        self.task = UpdateTask::Installing {
            info,
            stage: InstallStage::Restarting,
        };
        self.advance(current_version)
    }

    pub fn fail_install(
        &mut self,
        current_version: &str,
        stage: TaskErrorStage,
        info: UpdateInfo,
        message: String,
    ) -> UpdateState {
        self.task = UpdateTask::Error {
            stage,
            info,
            message,
        };
        self.advance(current_version)
    }

    pub fn mark_pending_restart(
        &mut self,
        current_version: &str,
        info: UpdateInfo,
        message: String,
    ) -> UpdateState {
        self.task = UpdateTask::InstalledPendingRestart { info, message };
        self.advance(current_version)
    }

    pub fn relaunch_target(&self) -> Result<(UpdateInfo, Option<PathBuf>), String> {
        let UpdateTask::InstalledPendingRestart { info, .. } = &self.task else {
            return Err("当前不处于等待重启的已安装状态。".into());
        };
        Ok((info.clone(), self.installed_app_path.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candidate(version: &str, sig: &str, url: &str) -> UpdateCandidate {
        UpdateCandidate {
            info: UpdateInfo {
                artifact_id: artifact_id(version, sig, url),
                current_version: "0.1.41".into(),
                version: version.into(),
                pub_date: Some("2026-12-12T08:00:00Z".into()),
                notes: format!("## v{version}"),
                release_url: format!(
                    "https://github.com/yk-liang/agent-session-manager/releases/tag/v{version}"
                ),
            },
            eligibility: UpdateEligibility {
                can_in_app_update: true,
                reason: "writable".into(),
                app_path: Some("/Applications/Agent Session Manager.app".into()),
                message: None,
            },
        }
    }

    fn apply_check(
        store: &mut UpdateStore<String>,
        source: CheckSource,
        result: CheckResult<String>,
        at: u64,
    ) -> UpdateState {
        let CheckBegin::Started { generation, .. } = store.begin_check("0.1.41", source) else {
            panic!("expected check to start");
        };
        store
            .finish_check("0.1.41", generation, result, at)
            .expect("expected check to complete")
    }

    fn make_ready_store(cand: &UpdateCandidate) -> UpdateStore<String> {
        let mut store = UpdateStore::default();
        apply_check(
            &mut store,
            CheckSource::Auto,
            CheckResult::Available {
                candidate: cand.clone(),
                payload: cand.info.artifact_id.clone(),
                allow_loopback_http: false,
            },
            1000,
        );
        let DownloadBegin::Started {
            task_id,
            payload,
            info,
            ..
        } = store
            .begin_download("0.1.41", &cand.info.artifact_id, None, |_, _| Ok(()))
            .unwrap()
        else {
            panic!("expected download to start");
        };
        store
            .finish_download_ok("0.1.41", task_id, payload, info, vec![1, 2, 3])
            .unwrap();
        store
    }

    #[test]
    fn coalesces_checks_and_keeps_manual_outcome_when_silent_check_fails() {
        let mut store: UpdateStore<String> = UpdateStore::default();
        let CheckBegin::Started { generation, .. } = store.begin_check("0.1.41", CheckSource::Auto)
        else {
            panic!("expected start");
        };
        let CheckBegin::Coalesced { state, upgraded } =
            store.begin_check("0.1.41", CheckSource::Menu)
        else {
            panic!("expected coalesced");
        };
        assert!(upgraded);
        assert_eq!(state.check.source, Some(CheckSource::Menu));

        let done = store
            .finish_check("0.1.41", generation, CheckResult::UpToDate, 2000)
            .unwrap();
        assert_eq!(done.check.outcome, CheckOutcome::UpToDate);
        assert_eq!(done.check.checked_at, Some(2000));

        // 静默检查失败不得覆盖手动检查的 UpToDate 结果和时间。
        let after_auto_err = apply_check(
            &mut store,
            CheckSource::Auto,
            CheckResult::Error {
                message: "offline".into(),
                release_url: "https://example.com".into(),
            },
            3000,
        );
        assert!(!after_auto_err.check.in_flight);
        assert_eq!(after_auto_err.check.outcome, CheckOutcome::UpToDate);
        assert_eq!(after_auto_err.check.checked_at, Some(2000));
    }

    #[test]
    fn preserves_ready_package_across_recheck_and_enforces_exact_replace_and_install_identity() {
        let cand_a = candidate("0.1.42", "sigA", "https://example.com/a.tar.gz");
        let cand_repack = candidate("0.1.42", "sigA2", "https://example.com/a.tar.gz");
        let cand_b = candidate("0.1.43", "sigB", "https://example.com/b.tar.gz");
        let mut store = make_ready_store(&cand_a);

        // 已下载时暂停自动检查，允许手动复查；复查失败保留原包且不误报最新。
        assert!(matches!(
            store.begin_check("0.1.41", CheckSource::Auto),
            CheckBegin::Skipped(_)
        ));
        let failed = apply_check(
            &mut store,
            CheckSource::Menu,
            CheckResult::Error {
                message: "offline".into(),
                release_url: "https://example.com".into(),
            },
            2000,
        );
        assert!(matches!(failed.check.outcome, CheckOutcome::Error { .. }));
        assert_eq!(failed.candidate, Some(cand_a.clone()));

        // 同版重打与新版均保留原包 A，且替换下载必须同时匹配目标 ID 与待放弃的原包 ID。
        let after_repack = apply_check(
            &mut store,
            CheckSource::Settings,
            CheckResult::Available {
                candidate: cand_repack.clone(),
                payload: cand_repack.info.artifact_id.clone(),
                allow_loopback_http: false,
            },
            3000,
        );
        assert_eq!(after_repack.candidate, Some(cand_repack.clone()));
        assert!(store
            .begin_download("0.1.41", &cand_repack.info.artifact_id, None, |_, _| Ok(()))
            .is_err());
        assert!(store
            .begin_download(
                "0.1.41",
                &cand_repack.info.artifact_id,
                Some("wrong-ready-id"),
                |_, _| Ok(()),
            )
            .is_err());
        assert!(store
            .begin_install("0.1.41", &cand_repack.info.artifact_id)
            .is_err());

        // 目标已变为 B 时，用旧目标 ID 即使带原包 ID 也不得放弃 A。
        apply_check(
            &mut store,
            CheckSource::Settings,
            CheckResult::Available {
                candidate: cand_b.clone(),
                payload: cand_b.info.artifact_id.clone(),
                allow_loopback_http: false,
            },
            4000,
        );
        assert!(store
            .begin_download(
                "0.1.41",
                &cand_repack.info.artifact_id,
                Some(&cand_a.info.artifact_id),
                |_, _| Ok(()),
            )
            .is_err());

        // 远端无匹配时保留原包 A，需按精确 ID 显式放弃。
        let after_none = apply_check(
            &mut store,
            CheckSource::Settings,
            CheckResult::UpToDate,
            5000,
        );
        assert!(after_none.candidate.is_none());
        assert!(store.discard_ready("0.1.41", "wrong-id").is_err());
        let discarded = store
            .discard_ready("0.1.41", &cand_a.info.artifact_id)
            .unwrap();
        assert_eq!(discarded.task, UpdateTask::Idle);
    }

    #[test]
    fn cancel_download_requires_matching_task_id_and_blocks_checks_while_busy() {
        let cand_a = candidate("0.1.42", "sigA", "https://example.com/a.tar.gz");
        let mut store: UpdateStore<String> = UpdateStore::default();
        apply_check(
            &mut store,
            CheckSource::Settings,
            CheckResult::Available {
                candidate: cand_a.clone(),
                payload: "pA".into(),
                allow_loopback_http: false,
            },
            1000,
        );

        let DownloadBegin::Started {
            task_id: first_id, ..
        } = store
            .begin_download("0.1.41", &cand_a.info.artifact_id, None, |_, _| Ok(()))
            .unwrap()
        else {
            panic!("expected download");
        };
        assert!(matches!(
            store.begin_check("0.1.41", CheckSource::Menu),
            CheckBegin::Skipped(_)
        ));
        store
            .finish_download_err(
                "0.1.41",
                first_id,
                TaskErrorStage::Download,
                cand_a.info.clone(),
                "timeout".into(),
            )
            .unwrap();

        let DownloadBegin::Started {
            task_id: retry_id, ..
        } = store
            .begin_download("0.1.41", &cand_a.info.artifact_id, None, |_, _| Ok(()))
            .unwrap()
        else {
            panic!("expected retry download");
        };
        // 过期取消指令不得中止新一轮重试下载。
        assert!(store.cancel_download("0.1.41", first_id, None).is_none());
        assert!(store.is_active_download(retry_id));
        assert!(store.cancel_download("0.1.41", retry_id, None).is_some());
        assert!(store
            .update_download_progress("0.1.41", retry_id, 100, Some(200))
            .is_none());
    }
}
