use super::{Generation, InputImage, MAX_PROMPT_BYTES, Preset};
use crate::inference::{BODY_TOO_LARGE, INVALID_BODY, read_body_with_deadline};
use axum::{
    body::Body,
    extract::{FromRequest, Multipart, Request, multipart::Field},
};
use std::time::Duration;

pub(in crate::inference) const MAX_EDIT_BODY_BYTES: usize = InputImage::MAX_BYTES + 64 * 1024;
type Failure = (u16, &'static str);

pub(super) async fn read_form(req: Request) -> Result<(Generation, Vec<u8>), Failure> {
    let content_type = crate::auth::browser::one(req.headers(), "content-type");
    if !content_type
        .and_then(|value| value.split_once(';'))
        .is_some_and(|(media, _)| media.trim().eq_ignore_ascii_case("multipart/form-data"))
    {
        return Err(INVALID_BODY);
    }
    let (parts, body) = req.into_parts();
    let body = read_body_with_deadline(body, MAX_EDIT_BODY_BYTES, Duration::from_secs(20)).await?;
    let mut form = Multipart::from_request(Request::from_parts(parts, Body::from(body)), &())
        .await
        .map_err(|_| INVALID_BODY)?;
    let (mut model, mut prompt, mut image, mut preset) = (None, None, None, None);
    while let Some(mut field) = form.next_field().await.map_err(|_| INVALID_BODY)? {
        match (field.name(), field.file_name()) {
            (Some("model"), None) if model.is_none() => {
                let name = field_bytes(&mut field, 128, INVALID_BODY).await?;
                let name = String::from_utf8(name).map_err(|_| INVALID_BODY)?;
                model = Some(
                    serde_json::from_value(serde_json::Value::String(name))
                        .map_err(|_| INVALID_BODY)?,
                );
            }
            (Some("prompt"), None) if prompt.is_none() => {
                let bytes = field_bytes(&mut field, MAX_PROMPT_BYTES, INVALID_BODY).await?;
                prompt = Some(String::from_utf8(bytes).map_err(|_| INVALID_BODY)?);
            }
            (Some("preset"), None) if preset.is_none() => {
                let bytes = field_bytes(&mut field, 16, INVALID_BODY).await?;
                let name = String::from_utf8(bytes).map_err(|_| INVALID_BODY)?;
                preset = Some(
                    serde_json::from_value::<Preset>(serde_json::Value::String(name))
                        .map_err(|_| INVALID_BODY)?,
                );
            }
            (Some("image" | "image[]"), Some(_)) if image.is_none() => {
                image = Some(field_bytes(&mut field, InputImage::MAX_BYTES, BODY_TOO_LARGE).await?);
            }
            _ => return Err(INVALID_BODY),
        }
    }
    let input = Generation {
        model: model.ok_or(INVALID_BODY)?,
        prompt: prompt.ok_or(INVALID_BODY)?,
        preset: preset.unwrap_or_default(),
    };
    if !input.valid_prompt() {
        return Err(INVALID_BODY);
    }
    Ok((input, image.ok_or(INVALID_BODY)?))
}

async fn field_bytes(
    field: &mut Field<'_>,
    limit: usize,
    overflow: Failure,
) -> Result<Vec<u8>, Failure> {
    let mut bytes = Vec::new();
    while let Some(chunk) = field.chunk().await.map_err(|_| INVALID_BODY)? {
        if chunk.len() > limit - bytes.len() {
            return Err(overflow);
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}
