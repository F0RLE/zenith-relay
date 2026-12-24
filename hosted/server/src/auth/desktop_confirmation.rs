use super::*;
use axum::extract::Path;
use confirmation::{Mutation, OwnerAction};
use uuid::Uuid;

pub(super) enum Command {
    Trust(desktop_auth::Change),
    Device(devices::Change),
    Copy(source_copy::Approval),
    Pool(devices::pool::Approval),
}

impl OwnerAction for Command {
    fn audit(&self) -> (&'static str, Option<Uuid>) {
        match self {
            Self::Trust(change) => change.audit(),
            Self::Device(change) => change.audit(),
            Self::Copy(change) => change.audit(),
            Self::Pool(change) => change.audit(),
        }
    }
}

impl confirmation::StoredAction for Command {
    fn attempts(admin: &Admin) -> &confirmation::CommandAttempts<Self> {
        &admin.desktop_changes
    }
}

pub(super) async fn verify(
    State(s): State<App>,
    Path(id): Path<String>,
    req: Request,
) -> Result<Response, confirmation::VerifyError> {
    let (command, proof) = confirmation::verify::<Command>(&s, &id, req).await?;
    Ok(match command {
        Command::Trust(change) => change.apply_confirmed(&s, &proof).await,
        Command::Device(change) => change.apply_confirmed(&s, &proof).await,
        Command::Copy(change) => change.apply_confirmed(&s, &proof).await,
        Command::Pool(change) => change.apply_confirmed(&s, &proof).await,
    })
}
