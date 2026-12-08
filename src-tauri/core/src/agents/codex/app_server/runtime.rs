use crate::agents::{find_executable, is_executable};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

const APP_EXECUTABLES: &[&str] = &[
    "Contents/Resources/codex",
    "Contents/Resources/codex-cli/CodexCLI.app/Contents/MacOS/codex",
    "Contents/Resources/codex-cli/bin/codex",
];

pub(super) fn executables(prefer_bundled: bool) -> Vec<PathBuf> {
    let cli = find_executable("codex");
    let mut paths = Vec::new();
    if !prefer_bundled { paths.extend(cli.iter().cloned()); }
    let home = dirs::home_dir();
    if let Some(home) = &home {
        paths.extend(app_executables(&home.join("Applications")));
    }
    paths.extend(app_executables(Path::new("/Applications")));
    if prefer_bundled { paths.extend(cli); }
    if let Some(home) = &home {
        // Linux 远程开发机上的 VS Code 扩展装在 ~/.vscode-server。
        let roots: &[&str] = if cfg!(target_os = "linux") {
            &[".vscode", ".vscode-insiders", ".vscode-server", ".vscode-server-insiders"]
        } else {
            &[".vscode", ".vscode-insiders"]
        };
        for directory in roots {
            paths.extend(extension_executables(
                &home.join(directory).join("extensions"),
            ));
        }
    }
    let mut seen = HashSet::new();
    paths.retain(|path| {
        is_executable(path) && seen.insert(path.canonicalize().unwrap_or_else(|_| path.clone()))
    });
    paths
}

fn app_executables(directory: &Path) -> impl Iterator<Item = PathBuf> + '_ {
    ["ChatGPT.app", "Codex.app"]
        .into_iter()
        .filter_map(move |app| {
            let bundle = directory.join(app);
            APP_EXECUTABLES
                .iter()
                .map(|relative| bundle.join(relative))
                .find(|path| is_executable(path))
        })
}

fn extension_executables(directory: &Path) -> Vec<PathBuf> {
    // 扩展按 `<系统>-<架构>`（如 macos-aarch64、linux-x86_64）分目录存放 codex。
    let platform = format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH);
    let Ok(entries) = directory.read_dir() else {
        return Vec::new();
    };
    let mut candidates: Vec<_> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name();
            let version = name
                .to_str()?
                .strip_prefix("openai.chatgpt-")?
                .split('-')
                .next()?;
            let version = version
                .split('.')
                .map(str::parse::<u32>)
                .collect::<Result<Vec<_>, _>>()
                .ok()?;
            Some((
                version,
                entry.path().join("bin").join(&platform).join("codex"),
            ))
        })
        .collect();
    candidates.sort_unstable_by(|a, b| b.cmp(a));
    candidates.into_iter().map(|(_, path)| path).collect()
}
