//! 内置入口插件的客户端配置路径解析。
//!
//! 每个客户端一个 [`PathSpec`]：统一「`base_dir_override`（测试/隔离）→ 环境变量覆盖 →
//! home 下默认目录」三级回退，以及主配置候选文件与附加文件清单。插件只声明 spec 与
//! 安装探测条件，不再各自硬编码路径。

use std::path::{Path, PathBuf};

pub(crate) struct AgentPaths {
    pub(crate) primary_display: String,
    pub(crate) files: Vec<PathBuf>,
    pub(crate) installed: bool,
    pub(crate) version: String,
}

pub(crate) fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("USERPROFILE").map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("."))
}

/// 客户端配置目录与文件布局。
pub(crate) struct PathSpec {
    /// `base_dir_override` 下的子目录名（测试/隔离根）。
    pub(crate) base_subdir: &'static str,
    /// 覆盖配置目录的环境变量。
    pub(crate) env_var: Option<&'static str>,
    /// 环境变量值是否 trim；trim 后为空视为未设置。不 trim 时与原始
    /// `PathBuf::from` 行为一致（含空串）。
    pub(crate) trim_env: bool,
    /// 默认配置目录（相对 home）。
    pub(crate) default_dir: &'static str,
    /// 主配置候选（按顺序取第一个存在的；都不存在时取第一个）。
    pub(crate) primary_candidates: &'static [&'static str],
    /// 追加在主配置之后的固定文件（相对配置目录）。
    pub(crate) extra_files: &'static [&'static str],
    /// 展示用主配置路径（`~` 开头）。
    pub(crate) display: &'static str,
}

impl PathSpec {
    pub(crate) fn resolve_dir(&self, base_dir_override: Option<&Path>) -> PathBuf {
        if let Some(base) = base_dir_override {
            return base.join(self.base_subdir);
        }
        if let Some(var) = self.env_var {
            if let Ok(custom) = std::env::var(var) {
                let value = if self.trim_env {
                    custom.trim()
                } else {
                    custom.as_str()
                };
                if !self.trim_env || !value.is_empty() {
                    return PathBuf::from(value);
                }
            }
        }
        home_dir().join(self.default_dir)
    }

    pub(crate) fn resolve_files(
        &self,
        base_dir_override: Option<&Path>,
    ) -> (PathBuf, Vec<PathBuf>) {
        let dir = self.resolve_dir(base_dir_override);
        let primary = self
            .primary_candidates
            .iter()
            .map(|name| dir.join(name))
            .find(|p| p.exists())
            .unwrap_or_else(|| dir.join(self.primary_candidates[0]));
        let mut files = vec![primary];
        files.extend(self.extra_files.iter().map(|name| dir.join(name)));
        (dir, files)
    }

    pub(crate) fn resolve_primary(&self, base_dir_override: Option<&Path>) -> (PathBuf, PathBuf) {
        let (dir, files) = self.resolve_files(base_dir_override);
        let primary = files.into_iter().next().unwrap_or_else(|| dir.clone());
        (dir, primary)
    }
}

pub(crate) fn dir_installed(base_dir_override: Option<&Path>, dir: &Path) -> bool {
    base_dir_override.is_some() || dir.exists()
}

pub(crate) const CLAUDE_CODE: PathSpec = PathSpec {
    base_subdir: "claude",
    env_var: Some("CLAUDE_CONFIG_DIR"),
    trim_env: true,
    default_dir: ".claude",
    primary_candidates: &["settings.json"],
    extra_files: &[],
    display: "~/.claude/settings.json",
};

pub(crate) const MINIMAX_CODE: PathSpec = PathSpec {
    base_subdir: "minimax",
    env_var: Some("MINIMAX_HOME"),
    trim_env: true,
    default_dir: ".minimax",
    primary_candidates: &["config.yaml"],
    extra_files: &[],
    display: "~/.minimax/config.yaml",
};

pub(crate) const CODEX_DESKTOP: PathSpec = PathSpec {
    base_subdir: "codex",
    env_var: Some("CODEX_HOME"),
    trim_env: false,
    default_dir: ".codex",
    primary_candidates: &["config.toml"],
    extra_files: &["qwitch_models.json"],
    display: "~/.codex/config.toml",
};

pub(crate) const OPENCODE: PathSpec = PathSpec {
    base_subdir: "opencode",
    env_var: Some("OPENCODE_CONFIG_DIR"),
    trim_env: false,
    default_dir: ".config/opencode",
    primary_candidates: &["opencode.jsonc", "opencode.json", "config.json"],
    extra_files: &[],
    display: "~/.config/opencode/opencode.jsonc",
};

pub(crate) const MIMO: PathSpec = PathSpec {
    base_subdir: "mimocode",
    env_var: Some("MIMOCODE_CONFIG_DIR"),
    trim_env: false,
    default_dir: ".config/mimocode",
    primary_candidates: &["mimocode.jsonc", "mimocode.json", "config.json"],
    extra_files: &[],
    display: "~/.config/mimocode/mimocode.jsonc",
};

pub(crate) const ZCODE: PathSpec = PathSpec {
    base_subdir: "zcode",
    env_var: None,
    trim_env: false,
    default_dir: ".zcode",
    primary_candidates: &["v2/config.json"],
    extra_files: &["v2/provider_config.json"],
    display: "~/.zcode/v2/config.json",
};

pub(crate) const DSH: PathSpec = PathSpec {
    base_subdir: "dsh",
    env_var: Some("DSH_HOME"),
    trim_env: false,
    default_dir: ".dsh",
    primary_candidates: &["profiles/desktop/cordis.patch.yml"],
    extra_files: &[".env", ".credentials.yaml"],
    display: "~/.dsh/profiles/desktop/cordis.patch.yml",
};

pub(crate) const CLAUDE_CONFIG_UUID: &str = "00000000-0000-4000-8000-717769746368";

pub(crate) fn claude_desktop_paths(isolated: bool, base_dir_override: Option<&Path>) -> AgentPaths {
    let home = home_dir();
    let (base_support, active_dir, official_3p_dir) = if let Some(base) = base_dir_override {
        (
            base.to_path_buf(),
            base.join(if isolated {
                "Claude-Qwitch-3p"
            } else {
                "Claude-3p"
            }),
            base.join("Claude-3p"),
        )
    } else {
        #[cfg(target_os = "macos")]
        {
            let app_sup = home.join("Library/Application Support");
            let active = app_sup.join(if isolated {
                "Claude-Qwitch-3p"
            } else {
                "Claude-3p"
            });
            (app_sup.clone(), active, app_sup.join("Claude-3p"))
        }
        #[cfg(not(target_os = "macos"))]
        {
            let app_sup = std::env::var_os("LOCALAPPDATA")
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join("AppData/Local"));
            let active = app_sup.join(if isolated {
                "Claude-Qwitch-3p"
            } else {
                "Claude-3p"
            });
            (app_sup.clone(), active, app_sup.join("Claude-3p"))
        }
    };
    let main_cfg = if base_dir_override.is_some() {
        base_support.join("Claude/claude_desktop_config.json")
    } else {
        #[cfg(target_os = "macos")]
        {
            base_support.join("Claude/claude_desktop_config.json")
        }
        #[cfg(not(target_os = "macos"))]
        {
            let roaming = std::env::var_os("APPDATA")
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join("AppData/Roaming"));
            roaming.join("Claude/claude_desktop_config.json")
        }
    };
    let lib_dir = active_dir.join("configLibrary");
    let official_3p_lib = official_3p_dir.join("configLibrary");
    let installed = base_dir_override.is_some()
        || main_cfg.parent().is_some_and(|p| p.exists())
        || active_dir.exists()
        || official_3p_dir.exists();
    let mut files = vec![
        main_cfg,
        lib_dir.join(format!("{CLAUDE_CONFIG_UUID}.json")),
        lib_dir.join("_meta.json"),
        official_3p_dir.join("claude_desktop_config.json"),
    ];
    if official_3p_dir != active_dir {
        files.push(official_3p_lib.join(format!("{CLAUDE_CONFIG_UUID}.json")));
        files.push(official_3p_lib.join("_meta.json"));
        files.push(active_dir.join("claude_desktop_config.json"));
    }
    AgentPaths {
        primary_display: if isolated {
            "~/Library/Application Support/Claude-Qwitch-3p & Claude-3p/".into()
        } else {
            "~/Library/Application Support/Claude-3p/configLibrary/".into()
        },
        files,
        installed,
        version: "2.x 3p".into(),
    }
}

#[cfg(target_os = "macos")]
pub(crate) fn claude_desktop_twin_data_dir() -> PathBuf {
    home_dir().join("Library/Application Support/Claude-Qwitch-3p")
}

fn expand_tilde(raw: &str) -> PathBuf {
    if raw == "~" {
        return home_dir();
    }
    if let Some(rest) = raw.strip_prefix("~/").or_else(|| raw.strip_prefix("~\\")) {
        return home_dir().join(rest);
    }
    PathBuf::from(raw)
}

pub(crate) fn is_named_profile_path(path: &Path) -> bool {
    path.parent()
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str())
        == Some("profiles")
        && path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| !n.is_empty() && !n.starts_with('.'))
}

pub(crate) fn default_hermes_root() -> PathBuf {
    let suffix = std::env::var("HERMES_DATA_DIR_SUFFIX").unwrap_or_default();
    #[cfg(target_os = "windows")]
    {
        let base = std::env::var_os("LOCALAPPDATA")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home_dir().join("AppData").join("Local"));
        base.join(format!("hermes{suffix}"))
    }
    #[cfg(not(target_os = "windows"))]
    {
        home_dir().join(format!(".hermes{suffix}"))
    }
}

/// 从 `~/Applications` 等路径缩短展示，非 home 下保留绝对路径。
pub(crate) fn display_path(path: &Path) -> String {
    let home = home_dir();
    if let Ok(rest) = path.strip_prefix(&home) {
        let rest = rest.to_string_lossy().replace('\\', "/");
        if rest.is_empty() {
            return "~".to_string();
        }
        return format!("~/{rest}");
    }
    path.to_string_lossy().into_owned()
}

pub(crate) struct HermesPaths {
    pub(crate) root: PathBuf,
    pub(crate) primary_config: PathBuf,
    pub(crate) files: Vec<PathBuf>,
}

pub(crate) fn resolve_hermes_paths(base_dir_override: Option<&Path>) -> HermesPaths {
    let (root, primary_config) = if let Some(base) = base_dir_override {
        let root = base.join("hermes");
        (root.clone(), root.join("config.yaml"))
    } else if let Ok(raw) = std::env::var("HERMES_HOME") {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            let path = expand_tilde(trimmed);
            if is_named_profile_path(&path) {
                let root = path
                    .parent()
                    .and_then(|p| p.parent())
                    .map(Path::to_path_buf)
                    .unwrap_or_else(|| path.clone());
                (root, path.join("config.yaml"))
            } else {
                (path.clone(), path.join("config.yaml"))
            }
        } else {
            let root = default_hermes_root();
            let cfg = root.join("config.yaml");
            (root, cfg)
        }
    } else {
        let root = default_hermes_root();
        let cfg = root.join("config.yaml");
        (root, cfg)
    };

    let mut files = vec![primary_config.clone()];
    let profiles_dir = root.join("profiles");
    if let Ok(entries) = std::fs::read_dir(&profiles_dir) {
        let mut profile_configs: Vec<PathBuf> = entries
            .flatten()
            .filter_map(|entry| {
                let dir = entry.path();
                let name = dir.file_name()?.to_str()?.to_string();
                if name.starts_with('.') || !dir.is_dir() {
                    return None;
                }
                let cfg = dir.join("config.yaml");
                (cfg.is_file() && cfg != primary_config).then_some(cfg)
            })
            .collect();
        profile_configs.sort();
        files.extend(profile_configs);
    }

    HermesPaths {
        root,
        primary_config,
        files,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("qwitch-paths-{tag}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("mkdir");
        dir
    }

    #[test]
    fn path_spec_prefers_base_override_and_falls_back_to_first_candidate() {
        let base = temp_dir("mimo");
        let (dir, files) = MIMO.resolve_files(Some(&base));
        assert_eq!(dir, base.join("mimocode"));
        assert_eq!(files, vec![base.join("mimocode/mimocode.jsonc")]);

        std::fs::create_dir_all(base.join("mimocode")).unwrap();
        std::fs::write(base.join("mimocode/mimocode.json"), "{}").unwrap();
        let (_, files) = MIMO.resolve_files(Some(&base));
        assert_eq!(files, vec![base.join("mimocode/mimocode.json")]);

        let (dir, primary) = CLAUDE_CODE.resolve_primary(Some(&base));
        assert_eq!(dir, base.join("claude"));
        assert_eq!(primary, base.join("claude/settings.json"));
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn path_spec_keeps_extra_files_in_order() {
        let base = temp_dir("multi");
        let (_, codex) = CODEX_DESKTOP.resolve_files(Some(&base));
        assert_eq!(
            codex,
            vec![
                base.join("codex/config.toml"),
                base.join("codex/qwitch_models.json"),
            ]
        );
        let (_, zcode) = ZCODE.resolve_files(Some(&base));
        assert_eq!(
            zcode,
            vec![
                base.join("zcode/v2/config.json"),
                base.join("zcode/v2/provider_config.json"),
            ]
        );
        let (_, dsh) = DSH.resolve_files(Some(&base));
        assert_eq!(
            dsh,
            vec![
                base.join("dsh/profiles/desktop/cordis.patch.yml"),
                base.join("dsh/.env"),
                base.join("dsh/.credentials.yaml"),
            ]
        );
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn claude_desktop_paths_keep_isolated_twin_layout() {
        let base = temp_dir("claude-desktop");
        let paths = claude_desktop_paths(true, Some(&base));
        assert_eq!(paths.files.len(), 7);
        assert_eq!(
            paths.files[0],
            base.join("Claude/claude_desktop_config.json")
        );
        assert_eq!(
            paths.files[1],
            base.join(format!(
                "Claude-Qwitch-3p/configLibrary/{CLAUDE_CONFIG_UUID}.json"
            ))
        );
        assert_eq!(
            paths.files[4],
            base.join(format!("Claude-3p/configLibrary/{CLAUDE_CONFIG_UUID}.json"))
        );
        assert_eq!(
            paths.files[6],
            base.join("Claude-Qwitch-3p/claude_desktop_config.json")
        );
        let _ = std::fs::remove_dir_all(base);
    }
}
