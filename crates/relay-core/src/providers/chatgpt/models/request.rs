use super::{
    AccountModelsClient, MAX_BASIS_POINTS_ACCESS_BYTES, ModelDiscoveryFailure,
    ModelDiscoveryFailureCode,
};
use crate::{
    Error,
    catalog::MAX_MODEL_CATALOG_BYTES,
    scheduler::refresh::http::{HttpClass, HttpSendError},
    transport::collect_limited,
};
use std::time::{Duration, SystemTime};

const TRANSPORT_RETRY_DELAY: Duration = Duration::from_millis(250);

impl AccountModelsClient {
    /// Only the native catalog GET is replayable here, never generation or a
    /// BPS permission check. The owning refresh job remains single-flight and
    /// every physical send re-enters the shared HTTP gate and revision fence.
    pub(super) async fn read_response(
        &self,
        request: reqwest::RequestBuilder,
        basis_points: bool,
    ) -> Result<(reqwest::StatusCode, Option<u64>, Vec<u8>), ModelDiscoveryFailure> {
        let mut retry_transport = !basis_points;
        loop {
            let attempt = request.try_clone().ok_or_else(|| {
                ModelDiscoveryFailure::new(ModelDiscoveryFailureCode::InvalidEndpoint)
            })?;
            let (response, permit) = match self
                .scope
                .send(&self.http, attempt, HttpClass::Ordinary)
                .await
            {
                Ok(sent) => sent,
                Err(HttpSendError::Transport { .. }) if retry_transport => {
                    retry_transport = false;
                    tokio::time::sleep(TRANSPORT_RETRY_DELAY).await;
                    continue;
                }
                Err(error) => {
                    return Err(ModelDiscoveryFailure::retryable(
                        ModelDiscoveryFailureCode::transport(error.is_timeout()),
                    ));
                }
            };
            let status = response.status();
            let retry_after_ms =
                crate::transport::retry_after_ms(response.headers(), SystemTime::now());
            let body = collect_limited(
                response,
                if basis_points {
                    MAX_BASIS_POINTS_ACCESS_BYTES
                } else {
                    MAX_MODEL_CATALOG_BYTES
                },
            )
            .await;
            // Release scarce HTTP capacity before waiting or starting another
            // attempt, including when a response body times out mid-transfer.
            drop(permit);
            match body {
                Ok(body) => return Ok((status, retry_after_ms, body)),
                Err(Error::Upstream(_))
                    if retry_transport && status.is_success() && retry_after_ms.is_none() =>
                {
                    retry_transport = false;
                    tokio::time::sleep(TRANSPORT_RETRY_DELAY).await;
                }
                Err(error) => {
                    let code = ModelDiscoveryFailureCode::from_body_error(&error);
                    return Err(ModelDiscoveryFailure {
                        retryable: code != ModelDiscoveryFailureCode::ResponseTooLarge,
                        retry_after_ms,
                        ..ModelDiscoveryFailure::new(code)
                    });
                }
            }
        }
    }
}
