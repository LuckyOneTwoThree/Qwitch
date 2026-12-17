//! 持久化分级运行日志：`logs/qwitch.log`（按大小轮转 + 凭据脱敏）。
//!
//! 打包版在 Windows (`windows_subsystem = "windows"`) 与 macOS `.app` 下
//! `eprintln!` 通常不可见；将关键迁移、保活、存储与网关告警落盘到数据目录，
//! 方便离线排障，同时复用 `redact_secrets` 防止明文凭据进入日志文件。

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

const MAX_LOG_BYTES: u64 = 5 * 1024 * 1024;
const MAX_ROTATED_FILES: usize = 2;

static LOG_PATH: OnceLock<PathBuf> = OnceLock::new();
static LOG_WRITE_LOCK: Mutex<()> = Mutex::new(());

pub fn init(data_dir: &Path) {
    let _ = LOG_PATH.set(data_dir.join("logs").join("qwitch.log"));
}

fn append_to_path(path: &Path, level: &str, target: &str, msg: &str) {
    let sanitized = crate::gateway::redact_secrets(msg);
    let line = format!(
        "[{}] [{}] [{}] {}\n",
        chrono::Utc::now().to_rfc3339(),
        level,
        target,
        sanitized.replace(['\r', '\n'], " ")
    );

    let _guard = LOG_WRITE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    rotate_if_needed(path, MAX_LOG_BYTES);

    let mut opts = OpenOptions::new();
    opts.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    if let Ok(mut file) = opts.open(path) {
        let _ = file.write_all(line.as_bytes());
    }
}

fn rotate_if_needed(path: &Path, max_bytes: u64) {
    let Ok(meta) = fs::metadata(path) else {
        return;
    };
    if meta.len() < max_bytes {
        return;
    }
    for idx in (1..=MAX_ROTATED_FILES).rev() {
        let dst = rotated_path(path, idx);
        if idx == 1 {
            let _ = fs::rename(path, &dst);
        } else {
            let src = rotated_path(path, idx - 1);
            if src.exists() {
                let _ = fs::rename(&src, &dst);
            }
        }
    }
}

fn rotated_path(path: &Path, idx: usize) -> PathBuf {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("qwitch.log");
    path.with_file_name(format!("{name}.{idx}"))
}

pub fn log(level: &str, target: &str, msg: &str) {
    if let Some(path) = LOG_PATH.get() {
        append_to_path(path, level, target, msg);
    }
}

pub fn warn(target: &str, msg: &str) {
    eprintln!("[Qwitch][WARN][{target}] {msg}");
    log("WARN", target, msg);
}

pub fn error(target: &str, msg: &str) {
    eprintln!("[Qwitch][ERROR][{target}] {msg}");
    log("ERROR", target, msg);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runtime_log_redacts_secrets_and_rotates_oversized_files() {
        let dir = std::env::temp_dir().join(format!("qwitch-rlog-{}", uuid::Uuid::new_v4()));
        let log_file = dir.join("logs").join("qwitch.log");
        fs::create_dir_all(log_file.parent().unwrap()).unwrap();

        append_to_path(
            &log_file,
            "ERROR",
            "gateway",
            "auth failed with Bearer sk-ant-secret-token-1234567890",
        );
        let content = fs::read_to_string(&log_file).unwrap();
        assert!(!content.contains("sk-ant-secret-token-1234567890"));
        assert!(content.contains("[ERROR] [gateway]"));

        // 触发轮转
        fs::write(&log_file, vec![b'a'; 128]).unwrap();
        rotate_if_needed(&log_file, 64);
        assert!(!log_file.exists());
        assert!(rotated_path(&log_file, 1).exists());

        let _ = fs::remove_dir_all(&dir);
    }
}
