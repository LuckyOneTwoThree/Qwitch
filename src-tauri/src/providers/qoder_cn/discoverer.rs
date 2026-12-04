use crate::domain::CredentialEnvelope;
use crate::providers::ProbeFuture;

pub fn probe_models(cred: &CredentialEnvelope) -> ProbeFuture<'_> {
    Box::pin(crate::storage::model_discovery::probe_qoder_cn_models(cred))
}
