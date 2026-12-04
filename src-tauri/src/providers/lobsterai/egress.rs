use std::sync::Arc;

use crate::plugins::egress::{EgressTransport, StandardHttpEgress};

pub fn egress() -> Arc<dyn EgressTransport> {
    Arc::new(StandardHttpEgress::new(
        "lobsterai",
        "https://lobsterai-server.youdao.com/api/proxy",
    ))
}
