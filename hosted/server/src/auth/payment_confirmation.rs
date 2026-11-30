use super::*;
use confirmation::{Execution, Mutation, Outcome, OwnerAction, Submission};
use uuid::Uuid;

pub(super) enum Command {
    Checkout(checkout::Change),
    Refund(refunds::Decision),
    Referral(referrals::Change),
}

impl OwnerAction for Command {
    fn audit(&self) -> (&'static str, Option<Uuid>) {
        match self {
            Self::Checkout(change) => change.audit(),
            Self::Refund(change) => change.audit(),
            Self::Referral(change) => change.audit(),
        }
    }
}

impl confirmation::StoredAction for Command {
    fn attempts(admin: &Admin) -> &confirmation::CommandAttempts<Self> {
        &admin.payment_changes
    }
}

impl Command {
    pub(super) async fn submit(self, s: &App, tag: hmac::Tag, submission: Submission) -> Response {
        submission.run(s, (tag, self)).await
    }
}

impl Mutation for Command {
    type Data = String;

    async fn execute(&self, s: &App, proof: Execution<'_>) -> Outcome<String> {
        match self {
            Self::Checkout(change) => change.execute(s, proof).await,
            Self::Refund(decision) => decision.execute(s, proof).await,
            Self::Referral(change) => change.execute(s, proof).await,
        }
        .into()
    }

    async fn respond(&self, result: sqlx::Result<String>) -> Response {
        match self {
            Self::Checkout(change) => change.respond(result),
            Self::Refund(decision) => decision.respond(result).await,
            Self::Referral(change) => change.respond(result),
        }
    }
}
