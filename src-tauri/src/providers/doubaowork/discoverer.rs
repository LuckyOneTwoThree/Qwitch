use crate::domain::CredentialEnvelope;
use crate::providers::ProbeFuture;

pub fn probe_models(cred: &CredentialEnvelope) -> ProbeFuture<'_> {
    Box::pin(async move {
        let client = crate::storage::model_discovery::discovery_http_client()?;
        match crate::storage::model_discovery::probe_doubao_work_live_models(&client, cred).await {
            Ok(models) => Ok(models),
            Err(live_err) => {
                crate::storage::model_discovery::probe_doubao_work_models().map_err(|_| live_err)
            }
        }
    })
}
