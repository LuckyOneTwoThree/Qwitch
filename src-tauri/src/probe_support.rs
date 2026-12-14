//! 真机探针（`#[ignore]` 测试）的公共前置。
//!
//! 真机探针要读本机真实数据目录里的库与主密钥、并指定一个真实账号，会访问真实上游、
//! 消耗少量额度，所以永远不进 CI（保持 `#[ignore]`）。这里把「定位数据目录 / 读主密钥 /
//! 取探测账号」收成一处：任何前置缺失都直接给出可执行的指引，而不是在
//! `.expect("读 master.key")` 里抛一句没头没尾的 panic。
//!
//! 约定：
//! - `QWITCH_PROBE_DATA_DIR`：覆盖数据目录（缺省按平台解析，与 `platform` 的真实路径一致）；
//! - `QWITCH_PROBE_ACCOUNT`：探针要用的账号 ID（**必填**，源码里不内置任何本机账号）；
//! - 主密钥只从数据目录的 `master.key` 读取，本模块不创建、不写入任何密钥。
//!
//! 手动执行（也可直接跑 `scripts/run-real-probes.sh`）：
//! `QWITCH_PROBE_ACCOUNT=<账号ID> cargo test --lib <探针名> -- --ignored --nocapture --test-threads=1`

use std::path::PathBuf;

use crate::domain::CredentialEnvelope;
use crate::storage::QwitchDatabase;

/// 一条真机探针的前置：真实数据目录里的库 + 主密钥。
pub(crate) struct ProbeContext {
    probe: String,
    pub(crate) master_key: [u8; 32],
    pub(crate) db: QwitchDatabase,
}

impl ProbeContext {
    /// 打开本机真实库。任何前置缺失都 panic 并给出可执行指引。
    pub(crate) fn open(probe: &str) -> Self {
        let data_dir = resolve_data_dir(probe);
        let key_path = data_dir.join("master.key");
        let key_hex = std::fs::read_to_string(&key_path).unwrap_or_else(|e| {
            fail(
                probe,
                &format!(
                    "读不到主密钥文件 {}（{e}）。签名版 macOS 构建把主密钥放在系统钥匙串、不落明文文件，\
                     探针读不到；请用 QWITCH_PROBE_DATA_DIR 指向一个含 master.key 的数据目录。",
                    key_path.display()
                ),
            )
        });
        let key_bytes = hex::decode(key_hex.trim()).unwrap_or_else(|e| {
            fail(
                probe,
                &format!("{} 不是合法的 hex：{e}", key_path.display()),
            )
        });
        let master_key: [u8; 32] = key_bytes.try_into().unwrap_or_else(|v: Vec<u8>| {
            fail(probe, &format!("主密钥长度应为 32 字节，实际 {}", v.len()))
        });
        let db_path = data_dir.join("qwitch.db");
        let db = QwitchDatabase::open(&db_path)
            .unwrap_or_else(|e| fail(probe, &format!("打开 {} 失败：{e}", db_path.display())));
        Self {
            probe: probe.to_string(),
            master_key,
            db,
        }
    }

    /// 取 `QWITCH_PROBE_ACCOUNT` 指定的账号凭据，并校验它属于 `tool_id`。
    pub(crate) fn credential(&self, tool_id: &str) -> (String, CredentialEnvelope) {
        let account_id = std::env::var("QWITCH_PROBE_ACCOUNT")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                fail(
                    &self.probe,
                    "未指定探测账号：请先设置 QWITCH_PROBE_ACCOUNT=<账号ID>（Qwitch「账号」页可复制）。",
                )
            });
        let cred = self
            .db
            .get_account_credential(&self.master_key, &account_id)
            .unwrap_or_else(|e| fail(&self.probe, &format!("取账号 {account_id} 的凭据失败：{e}")))
            .1;
        if cred.tool_id != tool_id {
            fail(
                &self.probe,
                &format!(
                    "账号 {account_id} 属于 {}，不是本探针需要的 {tool_id}；请换一个 {tool_id} 账号。",
                    cred.tool_id
                ),
            );
        }
        (account_id, cred)
    }
}

/// 用户主目录（探针读客户端配置目录时用）。
pub(crate) fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_default()
}

fn resolve_data_dir(probe: &str) -> PathBuf {
    if let Some(dir) = std::env::var_os("QWITCH_PROBE_DATA_DIR").filter(|v| !v.is_empty()) {
        return PathBuf::from(dir);
    }
    let (var, tail) = if cfg!(target_os = "macos") {
        ("HOME", "Library/Application Support/qwitch")
    } else if cfg!(target_os = "windows") {
        ("APPDATA", "qwitch")
    } else {
        ("HOME", ".local/share/qwitch")
    };
    let base = std::env::var_os(var)
        .map(PathBuf::from)
        .unwrap_or_else(|| fail(probe, &format!("环境变量 {var} 未设置，无法定位数据目录")));
    base.join(tail)
}

fn fail(probe: &str, reason: &str) -> ! {
    panic!(
        "真机探针 {probe} 无法启动：{reason}\n\
         手动执行：QWITCH_PROBE_ACCOUNT=<账号ID> cargo test --lib {probe} -- --ignored --nocapture --test-threads=1\n\
         探针会访问真实上游并消耗少量账号额度，只在需要核对线上行为时手动跑。"
    );
}
