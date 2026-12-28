//! Pi 与 OpenCode 自动加载的单文件扩展，用户改过的文件不会被覆盖或删除。

use super::{
    config_root, env_value, is_signed, read_optional, render, signed, write_atomic, Integration, State,
};
use std::fs;
use std::path::{Path, PathBuf};

const PI: &str = concat!(include_str!("node-inbox.js"), "\n", include_str!("pi.ts"));
const OPENCODE: &str = concat!(include_str!("node-inbox.js"), "\n", include_str!("opencode.js"));

pub struct Extension {
    path: PathBuf,
    content: String,
}

impl Extension {
    pub fn pi() -> Result<Self, String> {
        let root = config_root(env_value("PI_CODING_AGENT_DIR").as_deref(), ".pi/agent")?;
        Ok(Self { path: root.join("extensions/asm-ephemeral.ts"), content: signed(&render(PI, "pi")?) })
    }

    pub fn opencode() -> Result<Self, String> {
        let root = config_root(env_value("XDG_CONFIG_HOME").as_deref(), ".config")?;
        Ok(Self {
            path: root.join("opencode/plugins/asm-ephemeral.js"),
            content: signed(&render(OPENCODE, "opencode")?),
        })
    }
}

impl Integration for Extension {
    fn path(&self) -> &Path {
        &self.path
    }

    fn state(&self) -> Result<State, String> {
        match read_optional(&self.path)? {
            None => Ok(State::Disabled),
            Some(content) if content == self.content => Ok(State::Enabled),
            Some(content) if is_signed(&content) => Ok(State::Outdated),
            Some(_) => Err("同名文件不由本应用管理或已被修改，请先移走该文件".into()),
        }
    }

    fn install(&self) -> Result<(), String> {
        match self.state()? {
            State::Enabled => Ok(()),
            State::Disabled | State::Outdated => write_atomic(&self.path, &self.content),
        }
    }

    fn uninstall(&self) -> Result<(), String> {
        if read_optional(&self.path)?.is_some_and(|content| is_signed(&content)) {
            fs::remove_file(&self.path)
                .map_err(|error| format!("无法移除 {}：{error}", self.path.display()))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_unmodified_managed_files_are_replaced_or_removed() {
        let dir = tempfile::tempdir().unwrap();
        let extension =
            Extension { path: dir.path().join("extensions/asm-ephemeral.ts"), content: signed("current\n") };
        extension.install().unwrap();
        assert_eq!(extension.state(), Ok(State::Enabled));
        extension.uninstall().unwrap();
        assert_eq!(extension.state(), Ok(State::Disabled));

        fs::write(&extension.path, signed("previous release\n")).unwrap();
        assert_eq!(extension.state(), Ok(State::Outdated));
        extension.install().unwrap();
        assert_eq!(extension.state(), Ok(State::Enabled));

        for foreign in ["export default 1\n".to_string(), format!("{}// edited\n", extension.content)] {
            fs::write(&extension.path, &foreign).unwrap();
            assert!(extension.state().is_err());
            assert!(extension.install().is_err());
            extension.uninstall().unwrap();
            assert_eq!(fs::read_to_string(&extension.path).unwrap(), foreign);
        }
    }
}
