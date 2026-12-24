use crate::local_pool::error::{ErrorCode, LocalPoolError, Result as LocalResult};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum GatewayOAuthBindingRequest<'a> {
    Disabled,
    Current,
    Account(&'a str),
}

pub(super) fn gateway_oauth_binding_request(
    disabled: bool,
    current: bool,
    requested_account_id: Option<&str>,
) -> LocalResult<GatewayOAuthBindingRequest<'_>> {
    let requested_account_id = requested_account_id
        .map(str::trim)
        .filter(|account_id| !account_id.is_empty());
    if (disabled && current) || ((disabled || current) && requested_account_id.is_some()) {
        return Err(LocalPoolError::new(
            ErrorCode::InvalidState,
            "Choose exactly one Codex login mode",
        ));
    }
    Ok(if current {
        GatewayOAuthBindingRequest::Current
    } else if let Some(account_id) = requested_account_id {
        GatewayOAuthBindingRequest::Account(account_id)
    } else {
        GatewayOAuthBindingRequest::Disabled
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn binding_request_distinguishes_disabled_and_manual() {
        assert_eq!(
            gateway_oauth_binding_request(true, false, None).unwrap(),
            GatewayOAuthBindingRequest::Disabled
        );
        assert_eq!(
            gateway_oauth_binding_request(false, false, None).unwrap(),
            GatewayOAuthBindingRequest::Disabled
        );
        assert_eq!(
            gateway_oauth_binding_request(false, false, Some(" account-a ")).unwrap(),
            GatewayOAuthBindingRequest::Account("account-a")
        );
        assert_eq!(
            gateway_oauth_binding_request(false, true, None).unwrap(),
            GatewayOAuthBindingRequest::Current
        );
        assert!(gateway_oauth_binding_request(true, false, Some("account-a")).is_err());
        assert!(gateway_oauth_binding_request(false, true, Some("account-a")).is_err());
        assert!(gateway_oauth_binding_request(true, true, None).is_err());
    }
}
