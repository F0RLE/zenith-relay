use axum::response::Response;
use serde_json::{Value, json};

const PAGE_SIZE: usize = 32;

/// Returns the index of the last visible row only when another page exists.
pub(crate) fn truncate_page(rows: &mut Vec<Value>) -> Option<usize> {
    if rows.len() <= PAGE_SIZE {
        return None;
    }
    rows.truncate(PAGE_SIZE);
    Some(PAGE_SIZE - 1)
}

pub(crate) fn cursor_page(key: &'static str, mut rows: Vec<Value>) -> Response {
    let next = truncate_page(&mut rows).map(|last| &rows[last]["id"]);
    super::success(json!({key: rows, "next_before": next}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{body::to_bytes, http::StatusCode};

    #[tokio::test]
    async fn cursor_points_to_the_last_visible_row_only_when_there_is_more() {
        for (key, count, next) in [
            ("items", 0, Value::Null),
            ("items", PAGE_SIZE, Value::Null),
            ("items", PAGE_SIZE + 1, json!(PAGE_SIZE - 1)),
            ("keys", PAGE_SIZE + 1, json!(PAGE_SIZE - 1)),
        ] {
            let rows = (0..count).map(|id| json!({"id": id})).collect();
            let response = cursor_page(key, rows);
            assert_eq!(response.status(), StatusCode::OK);
            let bytes = to_bytes(response.into_body(), 5000).await.unwrap();
            let body: Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(
                body["data"][key].as_array().unwrap().len(),
                count.min(PAGE_SIZE)
            );
            assert_eq!(body["data"]["next_before"], next);
        }
    }
}
