mod integrations;
mod remote;
mod terminal;
mod updater;

use asm_core::{
    pricing, Backend, ChangeKind, CleanupQuery, EmptySessionTarget, EventQuery, EventSink,
    SessionRef, SummaryQuery,
};
use remote::{RemoteHostStatus, RemoteHub};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::Arc;
use tauri::ipc::Channel;
use tauri::{Emitter, Manager};

pub fn run_usage_collector_if_requested() -> Option<i32> {
    integrations::codex::capture_if_requested().or_else(asm_core::run_usage_collector_if_requested)
}

fn app_context() -> tauri::Context {
    tauri::generate_context!()
}

/// 供 `examples/rehearse_updater.rs` 调用的本机真包演练入口，复用主库唯一一次 `generate_context!()` 以免重复嵌入 Info.plist。
pub fn run_updater_rehearsal() {
    updater::run_rehearsal(app_context());
}
/// 位 0 表示有未保存的草稿，位 1 表示正在修改配置。
#[derive(Default)]
pub(crate) struct ConfigEditGuard(pub(crate) AtomicU8);

/// 从第一条删除前持续到全部删除结束；配置编辑的状态更新不会覆盖它。
#[derive(Default)]
pub(crate) struct DeleteGuard(pub(crate) AtomicBool);

/// 本机与远程命令的统一路由入口：host 为 None 走本机 Backend，否则走 RemoteHub。
pub(crate) struct BackendRouter {
    local: Arc<Backend>,
    remote: Arc<RemoteHub>,
}

impl BackendRouter {
    async fn call(
        &self,
        host: Option<String>,
        method: &'static str,
        params: Value,
    ) -> Result<Value, String> {
        self.call_with_progress(host, method, params, None).await
    }

    async fn call_with_progress(
        &self,
        host: Option<String>,
        method: &'static str,
        params: Value,
        progress: Option<Channel<Value>>,
    ) -> Result<Value, String> {
        let local = Arc::clone(&self.local);
        let remote = Arc::clone(&self.remote);
        run_backend(move || {
            let report: Arc<dyn Fn(Value) + Send + Sync> = Arc::new(move |value: Value| {
                if let Some(channel) = &progress {
                    let _ = channel.send(value);
                }
            });
            match host {
                None => local.handle(method, params, report.as_ref()),
                Some(host) => remote.call(&host, method, params, report),
            }
        })
        .await
    }

    fn set_foreground(&self, foreground: bool) {
        self.local.set_foreground(foreground);
        self.remote.set_foreground(foreground);
    }

    fn stop(&self) {
        self.local.stop();
        self.remote.shutdown();
    }

    pub(crate) fn stop_local_and_wait(&self, timeout: std::time::Duration) -> bool {
        self.local.stop_and_wait(timeout)
    }
}

fn exit_blocked(app: &tauri::AppHandle) -> bool {
    if app.state::<updater::UpdateInstallGuard>().0.load(Ordering::SeqCst) {
        return true;
    }
    if app.state::<DeleteGuard>().0.load(Ordering::SeqCst) {
        return true;
    }
    if app.state::<ConfigEditGuard>().0.load(Ordering::SeqCst) != 0 {
        let _ = app.emit("config-exit-requested", ());
        return true;
    }
    false
}

#[cfg(target_os = "macos")]
fn install_app_menu(app: &tauri::AppHandle) -> Result<(), Box<dyn std::error::Error>> {
    use tauri::menu::{Menu, MenuItem, MenuItemKind, PredefinedMenuItem};
    let menu = Menu::default(app)?;
    let Some(MenuItemKind::Submenu(app_menu)) = menu.items()?.into_iter().next() else {
        return Err(std::io::Error::other("Default application menu was not found").into());
    };
    let quit_text = PredefinedMenuItem::quit(app, None)?.text()?;
    let mut position = None;
    for (index, item) in app_menu.items()?.iter().enumerate() {
        if let MenuItemKind::Predefined(item) = item {
            if item.text()? == quit_text {
                position = Some(index);
                break;
            }
        }
    }
    let position =
        position.ok_or_else(|| std::io::Error::other("Default Quit menu item was not found"))?;
    // macOS 的默认退出项可能绕过 ExitRequested。
    app_menu.remove_at(position)?;
    let quit = MenuItem::with_id(
        app,
        "asm-guarded-quit",
        quit_text,
        true,
        Some("CmdOrCtrl+Q"),
    )?;
    app_menu.insert(&quit, position)?;
    let settings = MenuItem::with_id(app, "asm-settings", "设置…", true, Some("CmdOrCtrl+Comma"))?;
    let check_updates = MenuItem::with_id(app, "asm-check-updates", "检查更新…", true, None::<&str>)?;
    let separator = PredefinedMenuItem::separator(app)?;
    app_menu.insert(&check_updates, 1)?;
    app_menu.insert(&settings, 1)?;
    app_menu.insert(&separator, 1)?;
    app.set_menu(menu)?;
    Ok(())
}

#[tauri::command]
fn set_config_guard(state: tauri::State<'_, ConfigEditGuard>, dirty: bool, busy: bool) {
    state
        .0
        .store(u8::from(dirty) | (u8::from(busy) << 1), Ordering::SeqCst);
}

#[tauri::command]
fn set_delete_guard(state: tauri::State<'_, DeleteGuard>, active: bool) {
    state.0.store(active, Ordering::SeqCst);
}

#[tauri::command]
fn confirm_config_exit(
    app: tauri::AppHandle,
    state: tauri::State<'_, ConfigEditGuard>,
) -> Result<(), String> {
    if app.state::<updater::UpdateInstallGuard>().0.load(Ordering::SeqCst) {
        return Err("更新正在安装中，请稍后退出。".into());
    }
    if app.state::<DeleteGuard>().0.load(Ordering::SeqCst) {
        return Err("删除仍在进行，请稍后退出。".into());
    }
    if state.0.load(Ordering::SeqCst) & 2 != 0 {
        return Err("配置操作仍在进行，请稍后退出。".into());
    }
    state.0.store(0, Ordering::SeqCst);
    app.exit(0);
    Ok(())
}

// 文件 I/O 和外部命令在线程池执行，避免阻塞窗口线程。
pub(crate) async fn run_backend<T, F>(work: F) -> Result<T, String>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, String> + Send + 'static,
{
    tauri::async_runtime::spawn_blocking(work)
        .await
        .map_err(|error| format!("后台操作失败：{error}"))?
}

#[tauri::command]
async fn open_data_dir(agent: String) -> Result<(), String> {
    run_backend(move || {
        let path = asm_core::data_directory(&agent)?;
        tauri_plugin_opener::open_path(path, None::<&str>)
            .map_err(|error| format!("无法打开文件管理器：{error}"))
    })
    .await
}

/// 本机价格变化后通知前端，并让已连接的远程主机按摘要同步。
fn announce_pricing(app: &tauri::AppHandle, revision: u64) {
    let _ = app.emit("usage-pricing-updated", revision);
    app.state::<BackendRouter>().remote.notify_pricing_changed();
}

#[tauri::command]
async fn set_custom_price(
    app: tauri::AppHandle,
    input: pricing::CustomPriceInput,
) -> Result<pricing::PricingCatalogStatus, String> {
    run_backend(move || {
        let status = pricing::set_custom_price(input)?;
        announce_pricing(&app, status.revision);
        Ok(status)
    })
    .await
}

#[tauri::command]
async fn delete_custom_price(
    app: tauri::AppHandle,
    model: String,
) -> Result<pricing::PricingCatalogStatus, String> {
    run_backend(move || {
        let status = pricing::delete_custom_price(&model)?;
        announce_pricing(&app, status.revision);
        Ok(status)
    })
    .await
}

#[tauri::command]
async fn refresh_reference_prices(
    app: tauri::AppHandle,
) -> Result<pricing::PricingCatalogStatus, String> {
    run_backend(move || {
        let status = pricing::refresh_reference_prices();
        announce_pricing(&app, status.revision);
        Ok(status)
    })
    .await
}

#[tauri::command]
async fn search_reference_prices(
    query: String,
    limit: Option<usize>,
) -> Result<Vec<pricing::ReferenceSearchItem>, String> {
    run_backend(move || Ok(pricing::search_reference_prices(&query, limit.unwrap_or(30))))
        .await
}

#[tauri::command]
async fn list_usage_integrations() -> Result<Vec<integrations::UsageIntegration>, String> {
    run_backend(|| Ok(integrations::list())).await
}

#[tauri::command]
async fn set_usage_integration(
    agent: String,
    enabled: bool,
) -> Result<integrations::UsageIntegration, String> {
    run_backend(move || integrations::set(&agent, enabled)).await
}

#[tauri::command]
async fn terminal_options(app: tauri::AppHandle) -> Result<terminal::TerminalOptions, String> {
    terminal::options(app).await
}

#[tauri::command]
async fn resume_in_terminal(
    app: tauri::AppHandle,
    router: tauri::State<'_, BackendRouter>,
    agent: String,
    session_id: String,
    cwd: Option<String>,
    fork: Option<bool>,
    terminal: Option<terminal::Terminal>,
    host: Option<String>,
) -> Result<terminal::Terminal, String> {
    let command = match router
        .call(
            host.clone(),
            "resume_command",
            json!({ "agent": agent, "sessionId": session_id, "fork": fork }),
        )
        .await?
    {
        Value::String(command) => command,
        _ => return Err("该 Agent 不支持恢复会话".into()),
    };
    let (command, cwd) = match host {
        Some(host) => (remote::ssh::resume_command(&host, &command, cwd.as_deref()), None),
        None => (command, cwd),
    };
    terminal::launch(app, terminal.unwrap_or_default(), command, cwd).await
}

#[tauri::command]
async fn list_ssh_hosts(router: tauri::State<'_, BackendRouter>) -> Result<Vec<String>, String> {
    let remote = Arc::clone(&router.remote);
    run_backend(move || remote.ssh_hosts()).await
}

#[tauri::command]
fn remote_host_statuses(router: tauri::State<'_, BackendRouter>) -> Vec<RemoteHostStatus> {
    router.remote.statuses()
}

#[tauri::command]
fn connect_remote_host(router: tauri::State<'_, BackendRouter>, host: String) {
    router.remote.connect(&host);
}

#[tauri::command]
async fn disconnect_remote_host(router: tauri::State<'_, BackendRouter>, host: String) -> Result<(), String> {
    let remote = Arc::clone(&router.remote);
    run_backend(move || {
        remote.disconnect(&host);
        Ok(())
    })
    .await
}

#[tauri::command]
async fn login_remote_host(
    app: tauri::AppHandle,
    router: tauri::State<'_, BackendRouter>,
    host: String,
    terminal: Option<terminal::Terminal>,
) -> Result<terminal::Terminal, String> {
    let command = remote::ssh::login_command(&host)?;
    let used = terminal::launch(app, terminal.unwrap_or_default(), command, None).await?;
    router.remote.wait_login(&host);
    Ok(used)
}

#[tauri::command]
fn cancel_remote_login(router: tauri::State<'_, BackendRouter>, host: String) {
    router.remote.cancel_login(&host);
}

macro_rules! routed_commands {
    ($(
        $name:ident ( $($key:literal => $arg:ident : $ty:ty),* $(,)? )
    );* $(;)?) => {
        $(
            #[tauri::command]
            async fn $name(
                router: tauri::State<'_, BackendRouter>,
                $($arg: $ty,)*
                host: Option<String>,
            ) -> Result<Value, String> {
                router
                    .call(host, stringify!($name), json!({ $($key: $arg),* }))
                    .await
            }
        )*
    };
}

routed_commands! {
    list_agents();
    count_sessions(
        "agent" => agent: String,
        "includeEmpty" => include_empty: bool,
        "includeArchived" => include_archived: bool,
        "groupEditions" => group_editions: Option<bool>,
    );
    catalog(
        "agent" => agent: String,
        "includeEmpty" => include_empty: bool,
        "includeArchived" => include_archived: Option<bool>,
        "generation" => generation: u64,
        "revision" => revision: Option<u64>,
        "groupEditions" => group_editions: Option<bool>,
    );
    cancel_catalog("generation" => generation: u64);
    refine_catalog(
        "agent" => agent: String,
        "includeEmpty" => include_empty: bool,
        "includeArchived" => include_archived: Option<bool>,
        "generation" => generation: u64,
        "revision" => revision: Option<u64>,
    );
    read_tool_payload("token" => token: String);
    watch_sessions("agent" => agent: Option<String>, "generation" => generation: u64);
    cancel_conversation_search("generation" => generation: u64);
    read_session(
        "agent" => agent: String,
        "projectDir" => project_dir: String,
        "sessionId" => session_id: String,
        "view" => view: Option<bool>,
    );
    preview_empty_sessions("agent" => agent: String);
    set_session_archived(
        "agent" => agent: String,
        "projectDir" => project_dir: String,
        "sessionId" => session_id: String,
        "archived" => archived: bool,
    );
    resume_command(
        "agent" => agent: String,
        "sessionId" => session_id: String,
        "fork" => fork: Option<bool>,
    );
    usage_sync_status();
    check_usage_now();
    recollect_usage("agent" => agent: String);
    read_usage_summary("query" => query: SummaryQuery, "generation" => generation: u64);
    cancel_usage_summary("generation" => generation: u64);
    read_request_events("query" => query: EventQuery, "generation" => generation: u64);
    cancel_request_events("generation" => generation: u64);
    clear_orphan_requests("query" => query: CleanupQuery);
    get_model_prices("agent" => agent: Option<String>);
    get_current_config("agent" => agent: String);
    list_profiles("agent" => agent: String);
    save_profile(
        "agent" => agent: String,
        "name" => name: String,
        "expectedRevision" => expected_revision: String,
    );
    delete_profile("agent" => agent: String, "name" => name: String);
    update_config_file(
        "agent" => agent: String,
        "key" => key: String,
        "content" => content: String,
        "expectedRevision" => expected_revision: String,
    );
    get_config_workspace("agent" => agent: String);
    validate_config_content(
        "agent" => agent: String,
        "key" => key: String,
        "content" => content: String,
    );
    preview_config_change(
        "agent" => agent: String,
        "kind" => kind: ChangeKind,
        "target" => target: String,
    );
    apply_config_change(
        "agent" => agent: String,
        "kind" => kind: ChangeKind,
        "target" => target: String,
        "expectedCurrent" => expected_current: String,
        "expectedTarget" => expected_target: String,
    );
}

#[tauri::command]
async fn search_conversations(
    router: tauri::State<'_, BackendRouter>,
    agent: String,
    targets: Vec<SessionRef>,
    query: String,
    generation: u64,
    progress: Channel<Value>,
    host: Option<String>,
) -> Result<Value, String> {
    router
        .call_with_progress(
            host,
            "search_conversations",
            json!({ "agent": agent, "targets": targets, "query": query, "generation": generation }),
            Some(progress),
        )
        .await
}

#[tauri::command]
async fn delete_sessions(
    router: tauri::State<'_, BackendRouter>,
    agent: String,
    sessions: Vec<SessionRef>,
    progress: Channel<Value>,
    host: Option<String>,
) -> Result<Value, String> {
    router
        .call_with_progress(
            host,
            "delete_sessions",
            json!({ "agent": agent, "sessions": sessions }),
            Some(progress),
        )
        .await
}

#[tauri::command]
async fn delete_empty_sessions(
    router: tauri::State<'_, BackendRouter>,
    agent: String,
    targets: Vec<EmptySessionTarget>,
    progress: Channel<Value>,
    host: Option<String>,
) -> Result<Value, String> {
    router
        .call_with_progress(
            host,
            "delete_empty_sessions",
            json!({ "agent": agent, "targets": targets }),
            Some(progress),
        )
        .await
}

#[cfg(test)]
mod command_tests {
    use super::run_backend;
    use std::{
        future::Future,
        task::{Context, Poll, Waker},
    };

    #[test]
    fn waiting_backend_does_not_block_the_command_caller() {
        let caller = std::thread::current().id();
        let (release, wait) = std::sync::mpsc::channel();
        let mut request = Box::pin(run_backend(move || {
            assert_ne!(std::thread::current().id(), caller);
            wait.recv_timeout(std::time::Duration::from_secs(3))
                .map_err(|e| e.to_string())?;
            Ok(42)
        }));
        // 后端尚未收到放行信号时，首次轮询必须归还控制权给窗口线程。
        let mut context = Context::from_waker(Waker::noop());
        assert!(matches!(request.as_mut().poll(&mut context), Poll::Pending));
        release.send(()).unwrap();
        assert_eq!(tauri::async_runtime::block_on(request).unwrap(), 42);
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .manage(ConfigEditGuard::default())
        .manage(DeleteGuard::default())
        .manage(updater::UpdateInstallGuard::default())
        .manage(updater::UpdateManager::default())
        .setup(|app| {
            #[cfg(target_os = "macos")]
            {
                install_app_menu(app.handle())?;
                tauri::async_runtime::spawn_blocking(terminal::cleanup);
            }
            let emit_app = app.handle().clone();
            let emit: EventSink = Arc::new(move |event, payload| {
                let _ = emit_app.emit(event, payload);
            });
            let backend = Arc::new(Backend::new(Arc::clone(&emit)));
            let resource_dir = app.path().resource_dir().ok();
            let remote = RemoteHub::new(resource_dir, emit).map_err(std::io::Error::other)?;
            let pricing_app = app.handle().clone();
            app.manage(BackendRouter { local: backend, remote });
            tauri::async_runtime::spawn_blocking(|| {
                if asm_core::ensure_login_service().is_err() {
                    eprintln!("Could not register the background usage collector.");
                }
            });
            tauri::async_runtime::spawn_blocking(|| {
                if asm_core::recover_pending_config_transactions().is_err() {
                    eprintln!("Configuration recovery failed; open the configuration workspace to inspect the conflict");
                }
            });
            tauri::async_runtime::spawn_blocking(move || {
                if let Some(status) = pricing::refresh_if_stale() {
                    announce_pricing(&pricing_app, status.revision);
                }
            });
            Ok(())
        })
        .on_menu_event(|app, event| {
            if event.id().as_ref() == "asm-guarded-quit" && !exit_blocked(app) {
                app.exit(0);
            }
            if event.id().as_ref() == "asm-settings" {
                if let Some(window) = app.get_webview_window("main") {
                    let _ = window.unminimize();
                    let _ = window.set_focus();
                    let _ = window.emit("app-settings-requested", ());
                }
            }
            if event.id().as_ref() == "asm-check-updates" {
                if let Some(window) = app.get_webview_window("main") {
                    let _ = window.unminimize();
                    let _ = window.set_focus();
                    let _ = window.emit("app-update-check-requested", ());
                }
            }
        })
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::Focused(focused) = event {
                if *focused {
                    asm_core::check_login_service();
                }
                window.state::<BackendRouter>().set_foreground(*focused);
                let _ = window.emit("session-window-focus", focused);
            }
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                if exit_blocked(window.app_handle()) {
                    api.prevent_close();
                }
            }
        })
        // 单实例插件只负责聚焦窗口，配置库通过 flock 防止跨进程并发写入。
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            if let Some(w) = app.get_webview_window("main") {
                let _ = w.unminimize();
                let _ = w.set_focus();
            }
        }))
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_shell::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .invoke_handler(tauri::generate_handler![
            updater::get_update_state,
            updater::check_for_update,
            updater::download_update,
            updater::cancel_update_download,
            updater::install_and_restart_update,
            updater::relaunch_installed_update,
            refine_catalog,
            cancel_catalog,
            read_tool_payload,
            list_agents,
            open_data_dir,
            catalog,
            usage_sync_status,
            check_usage_now,
            recollect_usage,
            read_usage_summary,
            cancel_usage_summary,
            count_sessions,
            read_request_events,
            cancel_request_events,
            clear_orphan_requests,
            get_model_prices,
            set_custom_price,
            delete_custom_price,
            refresh_reference_prices,
            search_reference_prices,
            list_usage_integrations,
            set_usage_integration,
            watch_sessions,
            search_conversations,
            cancel_conversation_search,
            read_session,
            delete_sessions,
            preview_empty_sessions,
            delete_empty_sessions,
            set_session_archived,
            resume_command,
            resume_in_terminal,
            terminal_options,
            list_ssh_hosts,
            disconnect_remote_host,
            remote_host_statuses,
            connect_remote_host,
            login_remote_host,
            cancel_remote_login,
            get_current_config,
            list_profiles,
            save_profile,
            get_config_workspace,
            validate_config_content,
            preview_config_change,
            apply_config_change,
            set_config_guard,
            set_delete_guard,
            confirm_config_exit,
            delete_profile,
            update_config_file
        ])
        .build(app_context())
        .expect("error while building tauri application")
        .run(|app, event| {
            if matches!(event, tauri::RunEvent::Exit) {
                app.state::<BackendRouter>().stop();
            }
            // 外部退出请求也要遵守与窗口和菜单相同的保护。
            if let tauri::RunEvent::ExitRequested { api, .. } = event {
                if exit_blocked(app) {
                    api.prevent_exit();
                }
            }
        });
}
