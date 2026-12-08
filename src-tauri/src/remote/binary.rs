//! 打包（或开发构建）的 Linux asm-remote 程序；远端文件名带版本和内容哈希，内容不变即可复用。
use asm_core::shell_quote;
use sha2::{Digest, Sha256};
use std::fs::File;
use std::path::{Path, PathBuf};

/// 远端 `uname -sm` 输出、打包资源名与交叉编译目标。
type Target = (&'static [&'static str], &'static str, &'static str);

const TARGETS: [Target; 2] = [
    (&["Linux x86_64"], "asm-remote-linux-x86_64", "x86_64-unknown-linux-musl"),
    (&["Linux aarch64", "Linux arm64"], "asm-remote-linux-aarch64", "aarch64-unknown-linux-musl"),
];

pub struct LocalBinary {
    pub path: PathBuf,
    pub remote_name: String,
    pub sha256: String,
}

/// 与 `TARGETS` 一一对应，未打包的目标为 None。
pub struct LocalBinaries(Vec<Option<LocalBinary>>);

impl LocalBinaries {
    pub fn discover(resource_dir: Option<&Path>) -> Self {
        Self(TARGETS.iter().map(|&target| load(resource_dir, target)).collect())
    }

    pub fn for_uname(&self, uname: &str) -> Result<&LocalBinary, String> {
        let uname = uname.trim();
        let index = TARGETS
            .iter()
            .position(|(unames, ..)| unames.contains(&uname))
            .ok_or_else(|| format!("不支持的系统：{uname}"))?;
        self.0[index].as_ref().ok_or_else(|| "远程助手程序未打包".into())
    }

    /// 远端启动脚本里按 `uname -sm` 选择程序文件名的 case 分支。
    pub fn case_arms(&self) -> String {
        TARGETS
            .iter()
            .zip(&self.0)
            .filter_map(|((unames, ..), binary)| {
                let patterns: Vec<_> = unames.iter().map(|uname| format!("\"{uname}\"")).collect();
                Some(format!("{}) f={};;\n", patterns.join("|"), shell_quote(&binary.as_ref()?.remote_name)))
            })
            .collect()
    }
}

fn load(resource_dir: Option<&Path>, (_, resource, _triple): Target) -> Option<LocalBinary> {
    let mut candidates: Vec<PathBuf> = resource_dir.map(|dir| dir.join("remote").join(resource)).into_iter().collect();
    // 开发构建回退到 `npm run build:remote` 的交叉编译产物。
    #[cfg(debug_assertions)]
    candidates.push(Path::new(env!("CARGO_MANIFEST_DIR")).join("target").join(_triple).join("release/asm-remote"));
    let path = candidates.into_iter().find(|path| path.is_file())?;
    let mut hasher = Sha256::new();
    std::io::copy(&mut File::open(&path).ok()?, &mut hasher).ok()?;
    let sha256 = format!("{:x}", hasher.finalize());
    let remote_name = format!("asm-remote-{}-{}", env!("CARGO_PKG_VERSION"), &sha256[..12]);
    Some(LocalBinary { path, remote_name, sha256 })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_uname_to_bundled_binary_named_by_version_and_hash() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("remote/asm-remote-linux-x86_64");
        std::fs::create_dir_all(bin.parent().unwrap()).unwrap();
        std::fs::write(&bin, b"synthetic-elf").unwrap();

        let binaries = LocalBinaries::discover(Some(dir.path()));
        let found = binaries.for_uname("Linux x86_64\n").unwrap();
        assert_eq!(found.path, bin);
        assert_eq!(found.remote_name, format!("asm-remote-{}-{}", env!("CARGO_PKG_VERSION"), &found.sha256[..12]));
        assert!(binaries.case_arms().contains(&format!("\"Linux x86_64\") f='{}';;", found.remote_name)));
        assert_eq!(binaries.for_uname("Darwin arm64").err(), Some("不支持的系统：Darwin arm64".into()));
    }
}
