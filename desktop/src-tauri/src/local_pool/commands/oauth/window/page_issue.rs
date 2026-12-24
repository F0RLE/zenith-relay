//! A sign-in page can reject a login before OAuth identifies the user. This is
//! evidence about the window, never authority to change an account or a grant.
use super::{
    OAuthFlowStart, OAuthFlowStatus, SignInAttempt, SignInSurface, close_sign_in_attempt,
    sign_in_session, trusted_origin,
};
use crate::diagnostics::{hash_identifier, record_error};
use crate::local_pool::{commands::current_time_ms, state::DesktopState};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager};

const DETECTOR: &str = include_str!("page_issue.js");

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Issue {
    AccountDeactivated,
    // Preserve this reported spelling as unconfirmed, not an alias for a verified code.
    #[serde(rename = "account_diactivated")]
    UnconfirmedSpelling,
    DeactivatedWorkspace,
}

#[derive(Clone, Copy, Serialize)]
struct Observation {
    generation: u64,
    issue: Option<Issue>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct PageEvent<'a> {
    login_id: &'a str,
    status: OAuthFlowStatus,
    sign_in_page: Observation,
}

#[derive(Default)]
struct PageHistory {
    recorded: HashSet<Issue>,
}

impl PageHistory {
    fn record_once(&mut self, issue: Issue, log: impl FnOnce(Issue)) {
        if self.recorded.insert(issue) {
            log(issue);
        }
    }
}

fn matches_window(generation: u64, login_id: &str) -> impl Fn(u64, &SignInAttempt) -> bool {
    move |current, attempt| current == generation && attempt.login_id == login_id
}

async fn detect(surface: &SignInSurface) -> Option<Issue> {
    let url = surface.url().await?;
    if !trusted_origin(&url) {
        return None;
    }
    let issue = surface.evaluate_json::<Issue>(DETECTOR.into()).await?;
    // The document may have navigated between inspection and callback.
    (surface.url().await.as_ref() == Some(&url)).then_some(issue)
}

pub(super) fn watch(
    app: &AppHandle,
    surface: &SignInSurface,
    generation: u64,
    start: &OAuthFlowStart,
    configured_proxy: bool,
) {
    let app = app.clone();
    let surface = surface.clone();
    let login_id = start.login_id.clone();
    let expires_at_ms = start.expires_at_ms;
    let opened = Instant::now();
    tauri::async_runtime::spawn(async move {
        let flow = app.state::<DesktopState>().oauth_flow();
        // Non-pending events close the window. Recheck the snapshot at publication,
        // not on every idle poll (status reads the persisted OAuth attempt).
        let matches = matches_window(generation, &login_id);
        let current = || {
            let session = sign_in_session();
            current_time_ms() < expires_at_ms
                && session
                    .attempt
                    .as_ref()
                    .is_some_and(|attempt| matches(session.generation, attempt))
        };
        let publish = |issue| {
            app.emit_to(
                crate::tray::MAIN_WINDOW_LABEL,
                "relay-oauth-status",
                PageEvent {
                    login_id: &login_id,
                    status: OAuthFlowStatus::Pending,
                    sign_in_page: Observation { generation, issue },
                },
            )
        };
        if !current() {
            return;
        }
        let _ = publish(None); // A reopened window may share the previous login ID.
        let mut history = PageHistory::default();
        loop {
            tokio::time::sleep(Duration::from_millis(750)).await;
            if !current() {
                return;
            }
            let Ok(Some(issue)) =
                tokio::time::timeout(Duration::from_secs(3), detect(&surface)).await
            else {
                continue;
            };
            if !current() {
                return;
            }
            let Ok(start) = flow.status(&login_id) else {
                return;
            };
            if start.status != OAuthFlowStatus::Pending || start.login_id != login_id || !current()
            {
                return;
            }
            let delivered = publish(Some(issue)).is_ok();
            // Retry only an undelivered notice, without duplicating diagnostics.
            history.record_once(issue, |issue| {
                record_issue(&start, issue, configured_proxy, opened.elapsed());
            });
            if delivered {
                // Retire the browser and automation, not the OAuth listener. A valid
                // callback may still arrive before the user dismisses the notice.
                close_sign_in_attempt(matches);
                return;
            }
        }
    });
}

fn record_issue(start: &OAuthFlowStart, issue: Issue, configured_proxy: bool, elapsed: Duration) {
    let code = match issue {
        Issue::AccountDeactivated => "account_deactivated",
        Issue::UnconfirmedSpelling => "account_diactivated",
        Issue::DeactivatedWorkspace => "deactivated_workspace",
    };
    let client = serde_json::to_value(start.client_kind).unwrap_or_default();
    let route = if configured_proxy {
        "configured_proxy"
    } else {
        "direct"
    };
    record_error(
        "oauth-sign-in-page",
        Some(code),
        "Sign-in page reported a denial before the OAuth callback",
        &[
            ("login", hash_identifier(&start.login_id)),
            ("stage", "before_callback".into()),
            ("identity", "unverified".into()),
            (
                "oauth_client_kind",
                client.as_str().unwrap_or("unknown").into(),
            ),
            ("route", route.into()),
            ("elapsed_ms", elapsed.as_millis().to_string()),
            (
                "target_account",
                start
                    .target_account_id
                    .as_deref()
                    .map_or_else(|| "none".into(), hash_identifier),
            ),
        ],
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_distinct_denials_are_recorded_during_delivery_retries() {
        let mut history = PageHistory::default();
        let mut logged = Vec::new();
        let notices = [
            "null",
            r#""account_deactivated""#,
            "null",
            r#""account_deactivated""#,
            r#""deactivated_workspace""#,
        ];
        for raw in notices {
            if let Ok(issue) = serde_json::from_str::<Issue>(raw) {
                history.record_once(issue, |code| logged.push(code));
            }
        }
        assert_eq!(
            logged,
            [Issue::AccountDeactivated, Issue::DeactivatedWorkspace]
        );
    }

    #[test]
    fn page_result_is_closed_and_cannot_change_flow_status() {
        assert_eq!(
            serde_json::from_str::<Issue>(r#""account_diactivated""#).unwrap(),
            Issue::UnconfirmedSpelling
        );
        for untrusted in [
            r#""invalid_grant""#,
            r#""account_deactivated extra""#,
            r#"{"issue":"account_deactivated","email":"private"}"#,
            r#""access_denied""#,
        ] {
            assert!(serde_json::from_str::<Issue>(untrusted).is_err());
        }
        let event = PageEvent {
            login_id: "synthetic",
            status: OAuthFlowStatus::Pending,
            sign_in_page: Observation {
                generation: 3,
                issue: Some(Issue::AccountDeactivated),
            },
        };
        assert_eq!(
            serde_json::to_value(event).unwrap(),
            serde_json::json!({
                "loginId": "synthetic", "status": "pending",
                "signInPage": { "generation": 3, "issue": "account_deactivated" }
            })
        );
    }

    #[test]
    fn a_denial_cannot_report_or_close_a_replacement_even_for_the_same_login() {
        let attempt = SignInAttempt {
            login_id: "current".into(),
            _bridge: None,
            surface: None,
            automation: None,
            #[cfg(windows)]
            presentation: super::super::Presentation::Embedded,
        };
        let matches = matches_window(3, "current");
        assert!(matches(3, &attempt));
        assert!(!matches(4, &attempt));
        assert!(!matches_window(3, "other")(3, &attempt));
    }
}
