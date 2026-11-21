use super::{Terminal, TerminalOptions};
use block2::RcBlock;
use objc2::{msg_send, rc::Retained, runtime::AnyObject};
use objc2_app_kit::{NSRunningApplication, NSWorkspace, NSWorkspaceOpenConfiguration};
use objc2_foundation::{NSArray, NSBundle, NSError, NSString, NSURL};
use std::sync::Mutex;
use tauri::async_runtime::channel;
use tempfile::TempPath;

#[link(name = "UniformTypeIdentifiers", kind = "framework")]
extern "C" {
    static UTTypeUnixExecutable: &'static AnyObject;
}

fn application(workspace: &NSWorkspace, terminal: Terminal) -> Option<Retained<NSURL>> {
    workspace.URLForApplicationWithBundleIdentifier(&NSString::from_str(terminal.bundle_id()))
}

fn detect(workspace: &NSWorkspace) -> TerminalOptions {
    // macOS has no global terminal API. This is the file association set by terminal apps.
    // `objc2-app-kit` gates this selector on a separate UTType binding; the system constant
    // above is a UTType and the selector is available on our macOS 13+ deployment target.
    let default_url: Option<Retained<NSURL>> =
        unsafe { msg_send![workspace, URLForApplicationToOpenContentType: UTTypeUnixExecutable] };
    let associated_id = default_url
        .as_deref()
        .and_then(NSBundle::bundleWithURL)
        .and_then(|bundle| bundle.bundleIdentifier())
        .map(|id| id.to_string());
    let installed = Terminal::APPS
        .into_iter()
        .filter(|terminal| application(workspace, *terminal).is_some())
        .collect();
    TerminalOptions::new(installed, associated_id.as_deref())
}

pub(super) async fn options(app: tauri::AppHandle) -> Result<TerminalOptions, String> {
    let (send, mut receive) = channel(1);
    app.run_on_main_thread(move || {
        let _ = send.try_send(detect(&NSWorkspace::sharedWorkspace()));
    })
    .map_err(|err| format!("无法查询可用终端：{err}"))?;
    receive
        .recv()
        .await
        .ok_or_else(|| "无法查询可用终端。".into())
}

pub(super) async fn launch(
    app: tauri::AppHandle,
    script: TempPath,
    requested: Terminal,
) -> Result<Terminal, String> {
    let path = script
        .to_str()
        .ok_or("终端启动路径不是有效的 UTF-8")?
        .to_owned();
    let (send, mut receive) = channel(1);
    app.run_on_main_thread(move || {
        let workspace = NSWorkspace::sharedWorkspace();
        let terminal = match detect(&workspace).resolve(requested) {
            Ok(terminal) => terminal,
            Err(error) => {
                let _ = send.try_send(Err(error));
                return;
            }
        };
        let Some(app_url) = application(&workspace, terminal) else {
            let _ = send.try_send(Err(format!(
                "{} 当前不可用，请选择其他终端。",
                terminal.name()
            )));
            return;
        };
        let script = Mutex::new(Some(script));
        let complete = RcBlock::new(
            move |running: *mut NSRunningApplication, error: *mut NSError| {
                let Ok(mut pending) = script.lock() else {
                    return;
                };
                let Some(mut file) = pending.take() else {
                    return;
                };
                let result = if let Some(error) = unsafe { error.as_ref() } {
                    Err(format!(
                        "无法打开 {}（{} {}）。",
                        terminal.name(),
                        error.domain(),
                        error.code()
                    ))
                } else if running.is_null() {
                    Err(format!("无法打开 {}。", terminal.name()))
                } else {
                    // The workspace has accepted the file, but the terminal can still be waiting
                    // for confirmation. Only the running script (or TTL cleanup) may remove it now.
                    file.disable_cleanup(true);
                    Ok(terminal)
                };
                drop(file);
                let _ = send.try_send(result);
            },
        );
        let config = NSWorkspaceOpenConfiguration::configuration();
        config.setAddsToRecentItems(false);
        config.setAllowsRunningApplicationSubstitution(false);
        if terminal == Terminal::Ghostty {
            // Opening a new instance is necessary for Ghostty to receive its startup arguments.
            // Pass only our private script as its initial command; the script sets the original cwd.
            config.setCreatesNewApplicationInstance(true);
            config.setArguments(&NSArray::from_retained_slice(&[
                NSString::from_str("-e"),
                NSString::from_str("/bin/sh"),
                NSString::from_str("-c"),
                NSString::from_str(&format!("exec {}", crate::agents::shell_quote(&path))),
            ]));
            workspace.openApplicationAtURL_configuration_completionHandler(
                &app_url,
                &config,
                Some(&complete),
            );
        } else {
            let docs =
                NSArray::from_retained_slice(&[NSURL::fileURLWithPath(&NSString::from_str(&path))]);
            workspace.openURLs_withApplicationAtURL_configuration_completionHandler(
                &docs,
                &app_url,
                &config,
                Some(&complete),
            );
        }
    })
    .map_err(|err| format!("无法启动终端：{err}"))?;
    receive
        .recv()
        .await
        .ok_or_else(|| "系统未返回终端打开结果。".to_string())?
}
