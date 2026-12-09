use crate::domain::CredentialEnvelope;
use crate::providers::ProbeFuture;

pub fn probe_models(_cred: &CredentialEnvelope) -> ProbeFuture<'_> {
    Box::pin(async move { Ok(Vec::new()) })
}
