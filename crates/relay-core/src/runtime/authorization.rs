use super::AuthorizedRequestError;
use crate::scheduler::rotation::ExecutionCertainty;

/// Metadata and admission ownership shared by the first dispatch and its
/// proven authorization repair. Reusing it keeps retries on the same budget.
#[derive(Clone, Copy)]
pub(crate) struct AuthorizationDispatch<'a> {
    pub(crate) client_version: Option<&'a str>,
    pub(crate) identity_policy: super::AuthorizationIdentityPolicy,
    pub(crate) turn_scope: Option<&'a super::CodexTurnStateScope<'a>>,
    pub(crate) budget: Option<&'a crate::scheduler::rotation::SharedRequestBudget>,
    pub(crate) lease: Option<&'a super::CandidateLease>,
    pub(crate) usage_event: Option<DispatchUsage<'a>>,
}

#[derive(Clone, Copy)]
pub(crate) struct DispatchUsage<'a> {
    pub(crate) event: &'a crate::UsageEvent,
    pub(crate) siwc_socket_context: Option<&'a str>,
    pub(crate) siwc_catalog: Option<&'a dyn super::siwc_socket::NativeCatalog>,
    pub(crate) siwc_attempt: Option<&'a super::RouteAttemptContext>,
    pending_since: Option<std::time::Instant>,
}

impl<'a> DispatchUsage<'a> {
    pub(crate) fn tracked(event: &'a crate::UsageEvent, started: std::time::Instant) -> Self {
        Self {
            event,
            siwc_socket_context: None,
            siwc_catalog: None,
            siwc_attempt: None,
            pending_since: Some(started),
        }
    }

    pub(crate) fn observed(event: &'a crate::UsageEvent) -> Self {
        Self {
            event,
            siwc_socket_context: None,
            siwc_catalog: None,
            siwc_attempt: None,
            pending_since: None,
        }
    }

    pub(crate) fn with_siwc_socket_context(mut self, context: Option<&'a str>) -> Self {
        self.siwc_socket_context = context;
        self
    }

    pub(crate) fn with_siwc_catalog(
        mut self,
        catalog: Option<&'a dyn super::siwc_socket::NativeCatalog>,
    ) -> Self {
        self.siwc_catalog = catalog;
        self
    }

    pub(crate) fn with_siwc_attempt(mut self, attempt: &'a super::RouteAttemptContext) -> Self {
        self.siwc_attempt = Some(attempt);
        self
    }
}

impl AuthorizationDispatch<'_> {
    fn tracked_attempt(
        self,
        token_generation: Option<u64>,
    ) -> Option<(crate::UsageEvent, std::time::Instant)> {
        let usage = self.usage_event?;
        let started = usage.pending_since?;
        let mut event = usage.event.clone();
        if let Some(budget) = self.budget {
            event.attempt = u16::from(budget.dispatches());
        }
        event.account_token_generation = token_generation;
        Some((event, started))
    }
}

mod dispatch;
mod payload;
mod prepare;
mod rejection;

pub(crate) use rejection::has_unproven_authorization_rejection;

impl AuthorizedRequestError {
    /// A transport error after execute() starts does not prove that the
    /// provider did not accept the generation. Only a connection failure is
    /// known to be pre-send; never transparently replay an unknown outcome.
    pub(crate) fn execution_certainty(&self) -> ExecutionCertainty {
        match self {
            Self::ProgressTimeout
            | Self::HeadersTimeout
            | Self::SendStartTimeout
            | Self::WebsocketSend => ExecutionCertainty::Unknown,
            Self::Transport(error) if !error.is_connect() => ExecutionCertainty::Unknown,
            #[cfg(all(feature = "desktop-transport", not(test)))]
            Self::TransportBoring { connect: false } => ExecutionCertainty::Unknown,
            _ => ExecutionCertainty::NotSent,
        }
    }
}

#[cfg(test)]
use super::PreparedAuthorization;
#[cfg(test)]
use crate::providers::chatgpt::AgentIdentityCredential;
#[cfg(test)]
use prepare::agent_credential_fingerprint;
#[cfg(test)]
use reqwest::header::AUTHORIZATION;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tracked_usage_uses_dispatch_count_not_transport_attempts() {
        let mut template = crate::gateway::test_support::test_usage_event();
        template.attempt = 7;
        let budget = crate::scheduler::rotation::SharedRequestBudget::for_incoming_request(3);
        assert_eq!(budget.start_wire_attempt(), Some(1));
        assert_eq!(budget.start_wire_attempt(), Some(2));
        budget.start_dispatch().unwrap();
        let started = std::time::Instant::now();
        let dispatch = AuthorizationDispatch {
            client_version: None,
            identity_policy: crate::runtime::AuthorizationIdentityPolicy::PreserveUpstream,
            turn_scope: None,
            budget: Some(&budget),
            lease: None,
            usage_event: Some(DispatchUsage::tracked(&template, started)),
        };

        let (event, event_started) = dispatch.tracked_attempt(Some(3)).unwrap();
        assert_eq!(event.attempt, 1);
        assert_eq!(event.account_token_generation, Some(3));
        assert_eq!(event_started, started);

        let standalone = AuthorizationDispatch {
            budget: None,
            ..dispatch
        };
        let (event, _) = standalone.tracked_attempt(None).unwrap();
        assert_eq!(event.attempt, 7);
        assert_eq!(event.account_token_generation, None);

        let observed = AuthorizationDispatch {
            usage_event: Some(DispatchUsage::observed(&template)),
            ..dispatch
        };
        assert!(observed.tracked_attempt(Some(3)).is_none());
    }

    #[test]
    fn agent_turn_state_identity_ignores_signature_timestamp_but_tracks_credentials() {
        let agent = AgentIdentityCredential::new(
            "MC4CAQAwBQYDK2VwBCIEIAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8g".into(),
            "synthetic-runtime".into(),
            "synthetic-task".into(),
        )
        .unwrap();
        let prepare = |agent: &AgentIdentityCredential, timestamp| PreparedAuthorization {
            header_name: AUTHORIZATION,
            authorization: agent.authorization(timestamp).unwrap(),
            identity: None,
            token_generation: None,
            token_status: None,
            token_revision: None,
            agent_task_id: agent.task_id().map(str::to_string),
            agent_credential_fingerprint: Some(agent_credential_fingerprint(agent)),
            agent_identity_revision: Some(0),
        };
        let first = prepare(&agent, 1_000);
        let later_authorization = prepare(&agent, 2_000);
        assert_ne!(first.authorization, later_authorization.authorization);
        assert_eq!(
            first.turn_state_credential(),
            later_authorization.turn_state_credential()
        );
        let changed_task = prepare(&agent.with_task_id("another-task".into()).unwrap(), 2_000);
        assert_ne!(
            first.turn_state_credential(),
            changed_task.turn_state_credential()
        );
        let changed_runtime = AgentIdentityCredential::new(
            agent.private_key().into(),
            "another-runtime".into(),
            "synthetic-task".into(),
        )
        .unwrap();
        assert_ne!(
            first.turn_state_credential(),
            prepare(&changed_runtime, 2_000).turn_state_credential()
        );
    }
}
