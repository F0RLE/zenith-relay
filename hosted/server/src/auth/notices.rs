use super::*;
use axum::extract::Path;
use serde::Deserialize;
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Action {
    Save { title: String, message: String },
    Publish {},
    Discard {},
}

// Keep unknown-field rejection on the tagged command rather than a flattened struct.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Command {
    operation_id: Uuid,
    expected_revision: i32,
    command: Action,
}

struct Change {
    id: Uuid,
    command: Command,
}

impl Change {
    async fn parse(raw_id: &str, req: Request) -> Option<Self> {
        let id = raw_id.parse::<Uuid>().ok()?;
        let mut command = crate::setup::credential::<Command>(req).await?;
        if id.is_nil()
            || command.operation_id.is_nil()
            || !(0..i32::MAX).contains(&command.expected_revision)
        {
            return None;
        }
        match &mut command.command {
            Action::Save { title, message } => {
                *title = plain(title, 120, false)?.into();
                *message = plain(message, 4000, true)?.into();
            }
            _ if command.expected_revision == 0 => return None,
            _ => {}
        }
        Some(Self { id, command })
    }

    async fn apply(&self, s: &App, tag: &hmac::Tag) -> sqlx::Result<String> {
        let (verb, title, message) = match &self.command.command {
            Action::Save { title, message } => ("save", Some(title), Some(message)),
            Action::Publish {} => ("publish", None, None),
            Action::Discard {} => ("discard", None, None),
        };
        sqlx::query_scalar("SELECT relay_hosted.change_service_notice($1,$2,$3,$4,$5,$6,$7,$8)")
            .bind(&s.origin)
            .bind(tag.as_ref())
            .bind(self.id)
            .bind(self.command.operation_id)
            .bind(self.command.expected_revision)
            .bind(verb)
            .bind(title)
            .bind(message)
            .fetch_one(&s.pool)
            .await
    }
}

fn plain(value: &str, limit: usize, multiline: bool) -> Option<&str> {
    let value = value.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
    (!value.is_empty()
        && value.encode_utf16().count() <= limit
        && !value
            .chars()
            .any(|c| c.is_control() && !(multiline && matches!(c, '\n' | '\t'))))
    .then_some(value)
}

fn invalid() -> Response {
    http::error(
        StatusCode::BAD_REQUEST,
        "invalid_notice",
        "Invalid notification.",
    )
}

pub(super) async fn list(State(s): State<App>, headers: HeaderMap) -> Response {
    owner_projection(
        &s,
        &headers,
        db::current_installation_query!(closed "relay_hosted.owner_service_notices($1,$4)"),
        None,
    )
    .await
}

pub(super) async fn change(
    State(s): State<App>,
    Path(id): Path<String>,
    req: Request,
) -> http::ResponseResult {
    let (tag, change) = confirmation::prepare_closed_change(&s, req, |req| async move {
        Change::parse(&id, req).await.ok_or_else(invalid)
    })
    .await?;
    let result = change.apply(&s, &tag).await;
    Ok(respond(result, change.command.operation_id))
}

fn respond(result: sqlx::Result<String>, operation_id: Uuid) -> Response {
    match result.as_deref() {
        Ok("conflict") => http::error(
            StatusCode::CONFLICT,
            "notice_changed",
            "Review the current notification.",
        ),
        Ok("no_audience") => http::error(
            StatusCode::CONFLICT,
            "notice_no_audience",
            "No eligible customers.",
        ),
        Ok("capacity") => http::error(
            StatusCode::CONFLICT,
            "notice_capacity",
            "Notification limit reached.",
        ),
        Ok(code) => confirmation::mutation_response(code, operation_id, invalid),
        Err(_) => unavailable(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn accepts_plain_text_but_rejects_control_characters_and_foreign_fields() {
        assert_eq!(plain(" 标题 ", 2, false), Some("标题"));
        assert_eq!(plain("a\nb", 3, true), Some("a\nb"));
        for bad in [" ", "\n\n", "\u{feff}", "a\u{0}b", "a\nb", "🇺🇸"] {
            assert_eq!(plain(bad, 3, false), None);
        }
        for payload in [
            json!({"action":"save","title":"valid","message":"valid","recipient":"irrelevant"}),
            json!({"action":"publish","title":"never published directly"}),
            json!({"action":"discard","workspace":"not a caller field"}),
        ] {
            assert!(
                serde_json::from_value::<Command>(json!({
                    "expected_revision":1,"operation_id":Uuid::new_v4(),"command":payload
                }))
                .is_err()
            );
        }
    }
}
