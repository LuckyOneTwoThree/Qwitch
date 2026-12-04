use crate::domain::CredentialEnvelope;
use crate::providers::ProbeFuture;

pub fn probe_models(cred: &CredentialEnvelope) -> ProbeFuture<'_> {
    Box::pin(async move {
        let client = crate::storage::model_discovery::discovery_http_client()?;
        crate::storage::model_discovery::probe_lobsterai_models(&client, cred).await
    })
}
