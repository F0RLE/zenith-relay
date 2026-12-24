use rustls::crypto::aws_lc_rs as fixture_crypto;

#[path = "../test_support/oauth_peer.rs"]
mod oauth_peer;
pub(crate) use oauth_peer::*;
#[path = "../test_support/oidc.rs"]
pub(crate) mod oidc;

/// Same private HTTPS peer for management readers that accept an exchange
/// transport rather than taking a reqwest client directly.
pub(crate) struct Exchange(pub reqwest::Client);

impl crate::transport::HostedTransport for Exchange {
    fn exchange(
        &self,
        request: reqwest::Request,
    ) -> futures_util::future::BoxFuture<'_, std::io::Result<reqwest::Response>> {
        Box::pin(async move {
            self.0
                .execute(request)
                .await
                .map_err(|_| std::io::Error::other("fixture transport"))
        })
    }
}
