use super::{VerificationError, valid_reference};
use sqlx::PgPool;
use uuid::Uuid;

pub struct ReferralPaymentEvidence {
    pub merchant_binding: Uuid,
    pub event_reference: String,
    pub invoice_reference: String,
    pub revision: i64,
    pub disputed: bool,
    /// Cumulative verified principal loss in wallet microUSD, including refunds.
    pub deducted_micro_usd: i64,
}

pub trait ReferralPaymentVerifier {
    type Delivery: ?Sized;

    fn verify_referral_payment(
        &self,
        delivery: &Self::Delivery,
    ) -> impl Future<Output = Result<ReferralPaymentEvidence, VerificationError>> + Send;
}

pub async fn record<V: ReferralPaymentVerifier>(
    worker: &PgPool,
    verifier: &V,
    delivery: &V::Delivery,
) -> Result<(), super::CreditError> {
    use super::CreditError;
    let e = verifier
        .verify_referral_payment(delivery)
        .await
        .map_err(|err| match err {
            VerificationError::Rejected => CreditError::Unverified,
            VerificationError::Unavailable => CreditError::Unavailable,
        })?;
    if e.merchant_binding.is_nil()
        || !valid_reference(&e.event_reference)
        || !valid_reference(&e.invoice_reference)
        || e.revision <= 0
        || e.deducted_micro_usd < 0
    {
        return Err(CreditError::InvalidEvidence);
    }
    sqlx::query_scalar("SELECT relay_hosted.record_referral_payment_evidence($1,$2,$3,$4,$5,$6)")
        .bind(e.merchant_binding)
        .bind(e.event_reference)
        .bind(e.invoice_reference)
        .bind(e.revision)
        .bind(e.disputed)
        .bind(e.deducted_micro_usd)
        .fetch_one(worker)
        .await
        .map_err(super::storage)
        .and_then(|accepted| {
            if accepted {
                Ok(())
            } else {
                Err(CreditError::InvoiceMismatch)
            }
        })
}
