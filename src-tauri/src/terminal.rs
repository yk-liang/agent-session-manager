use serde::{Deserialize, Serialize};

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
mod script;

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Terminal {
    #[default]
    Auto,
    Terminal,
    ITerm2,
    Ghostty,
}

impl Terminal {
    #[cfg(target_os = "macos")]
    const APPS: [Self; 3] = [Self::Terminal, Self::ITerm2, Self::Ghostty];

    #[cfg(target_os = "macos")]
    fn bundle_id(self) -> &'static str {
        match self {
            Self::Terminal => "com.apple.Terminal",
            Self::ITerm2 => "com.googlecode.iterm2",
            Self::Ghostty => "com.mitchellh.ghostty",
            Self::Auto => unreachable!("resolve Auto before looking up a bundle ID"),
        }
    }

    #[cfg(target_os = "macos")]
    fn name(self) -> &'static str {
        match self {
            Self::Auto => "自动",
            Self::Terminal => "Terminal",
            Self::ITerm2 => "iTerm2",
            Self::Ghostty => "Ghostty",
        }
    }
}

#[derive(Debug, Serialize)]
pub(crate) struct TerminalOptions {
    available: Vec<Terminal>,
    automatic: Option<Terminal>,
}

#[cfg(target_os = "macos")]
impl TerminalOptions {
    fn new(available: Vec<Terminal>, associated_id: Option<&str>) -> Self {
        let automatic = available
            .iter()
            .copied()
            .find(|terminal| Some(terminal.bundle_id()) == associated_id)
            .or_else(|| {
                available
                    .contains(&Terminal::Terminal)
                    .then_some(Terminal::Terminal)
            });
        Self {
            available,
            automatic,
        }
    }

    fn resolve(&self, requested: Terminal) -> Result<Terminal, String> {
        if requested == Terminal::Auto {
            return self
                .automatic
                .ok_or_else(|| "未找到可自动选择的终端，请在设置中选择已安装的终端。".into());
        }
        self.available
            .contains(&requested)
            .then_some(requested)
            .ok_or_else(|| format!("{} 当前不可用，请选择其他终端。", requested.name()))
    }
}

pub(crate) async fn options(app: tauri::AppHandle) -> Result<TerminalOptions, String> {
    #[cfg(target_os = "macos")]
    return macos::options(app).await;
    #[cfg(not(target_os = "macos"))]
    {
        let _ = app;
        Ok(TerminalOptions {
            available: Vec::new(),
            automatic: None,
        })
    }
}

pub(crate) async fn launch(
    app: tauri::AppHandle,
    requested: Terminal,
    command: String,
    cwd: Option<String>,
) -> Result<Terminal, String> {
    #[cfg(target_os = "macos")]
    {
        let launch_script = super::run_backend(move || {
            let directory = script::private_directory()?;
            script::remove_expired(&directory, std::time::SystemTime::now());
            script::create(&directory, &command, cwd.as_deref())
        })
        .await?;
        macos::launch(app, launch_script, requested).await
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (app, requested, command, cwd);
        Err("终端恢复目前仅支持 macOS".into())
    }
}

#[cfg(target_os = "macos")]
pub(crate) fn cleanup() {
    if let Ok(directory) = script::private_directory() {
        script::remove_expired(&directory, std::time::SystemTime::now());
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    #[test]
    fn auto_matches_the_executable_association_and_only_falls_back_to_terminal() {
        let available = vec![Terminal::Terminal, Terminal::Ghostty];
        let matched = TerminalOptions::new(available.clone(), Some("com.mitchellh.ghostty"));
        assert_eq!(matched.resolve(Terminal::Auto).unwrap(), Terminal::Ghostty);
        assert_eq!(
            matched.resolve(Terminal::Terminal).unwrap(),
            Terminal::Terminal
        );
        let unsupported = TerminalOptions::new(available, Some("com.apple.TextEdit"));
        assert_eq!(
            unsupported.resolve(Terminal::Auto).unwrap(),
            Terminal::Terminal
        );
        assert!(unsupported.resolve(Terminal::ITerm2).is_err());
        let no_system_terminal = TerminalOptions::new(vec![Terminal::Ghostty], None);
        assert!(no_system_terminal.resolve(Terminal::Auto).is_err());
    }
}
