//! The caller holds the account/ledger single-flight guard for the whole action.
//! Host mutations must validate the captured account revision atomically with
//! their write. A stale action must never clear a newer redemption marker.

use super::{
    ResetCreditsError, ResetCreditsSnapshot, ResetErrorKind, ResetHttpResponse,
    ensure_reset_success, parse_reset_response,
};
use reqwest::StatusCode;
use std::future::Future;

pub trait ResetHost: Sync {
    type Authorization: Send + Sync;
    type Error: Send;

    fn validate(&self) -> Result<(), Self::Error>;
    fn error(error: ResetCreditsError) -> Self::Error;
    fn prepare(&self) -> impl Future<Output = Result<Self::Authorization, Self::Error>> + Send;
    fn recover(
        &self,
        rejected: &Self::Authorization,
    ) -> impl Future<Output = Result<Self::Authorization, Self::Error>> + Send;
    fn balance(
        &self,
        authorization: &Self::Authorization,
    ) -> impl Future<Output = Result<ResetHttpResponse, Self::Error>> + Send;
    fn clear_rejected(&self) -> Result<(), Self::Error>;
    /// Recheck eligibility and record the durable marker before sending.
    /// Return `None` without recording a marker when nothing will be sent.
    fn dispatch(
        &self,
        authorization: &Self::Authorization,
        request_id: &str,
        expiry_ms: Option<u64>,
    ) -> impl Future<Output = Result<Option<ResetHttpResponse>, Self::Error>> + Send;
}

pub fn definitely_rejected(status: StatusCode) -> bool {
    status.is_client_error()
        && !matches!(
            status,
            StatusCode::REQUEST_TIMEOUT | StatusCode::CONFLICT | StatusCode::TOO_EARLY
        )
}

pub fn available_expiry(snapshot: &ResetCreditsSnapshot) -> Result<Option<u64>, ResetCreditsError> {
    let message = match snapshot.available_count {
        Some(1..) => {
            return Ok(snapshot
                .next_expires_at
                .and_then(|expiry| u64::try_from(expiry).ok())
                .and_then(|expiry| expiry.checked_mul(1_000)));
        }
        Some(0) => "no reset credits are currently available for this account",
        None => "reset credit availability is not confirmed for this account",
    };
    Err(ResetCreditsError::new(ResetErrorKind::Conflict, message))
}

async fn read_balance<H: ResetHost>(
    host: &H,
    authorization: &H::Authorization,
) -> Result<ResetHttpResponse, H::Error> {
    host.validate()?;
    let balance = host.balance(authorization).await?;
    host.validate()?;
    Ok(balance)
}

fn confirmed_expiry<H: ResetHost>(balance: ResetHttpResponse) -> Result<Option<u64>, H::Error> {
    let snapshot = parse_reset_response(balance).map_err(H::error)?;
    available_expiry(&snapshot).map_err(H::error)
}

pub async fn redeem<H: ResetHost>(host: &H, request_id: &str) -> Result<bool, H::Error> {
    host.validate()?;
    let mut authorization = host.prepare().await?;
    let mut balance = read_balance(host, &authorization).await?;
    if balance.status == StatusCode::UNAUTHORIZED {
        authorization = host.recover(&authorization).await?;
        balance = read_balance(host, &authorization).await?;
    }
    let expiry = confirmed_expiry::<H>(balance)?;
    let Some(mut response) = host.dispatch(&authorization, request_id, expiry).await? else {
        return Ok(false);
    };
    host.validate()?;
    if response.status == StatusCode::UNAUTHORIZED {
        host.clear_rejected()?;
        authorization = host.recover(&authorization).await?;
        // Retry with current inventory and the same provider idempotency key.
        let expiry = confirmed_expiry::<H>(read_balance(host, &authorization).await?)?;
        let Some(retry) = host.dispatch(&authorization, request_id, expiry).await? else {
            return Ok(false);
        };
        response = retry;
        host.validate()?;
    }
    if definitely_rejected(response.status) {
        host.clear_rejected()?;
    }
    ensure_reset_success(response).map_err(H::error)?;
    Ok(true)
}

#[cfg(test)]
mod tests;
