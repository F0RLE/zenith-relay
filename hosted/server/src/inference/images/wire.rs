use base64::{Engine, engine::general_purpose::STANDARD};
use reqwest::{Client, Request};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::time::Duration;
use zenith_relay_core::{ProviderSource, source_api_key_header};

pub(crate) use super::raster::Dimensions;

pub(super) const DEADLINE: Duration = Duration::from_secs(150);
const MAX_JSON_BYTES: usize = 12 * 1024 * 1024;
const MAX_IMAGE_BYTES: usize = 8 * 1024 * 1024;
// Allow both the upload and response, their encoded representations and
// an RGBA16 decode. Admission never needs to parse a body to estimate this.
pub(in crate::inference) const WORKING_BYTES: usize =
    2 * (MAX_JSON_BYTES + MAX_IMAGE_BYTES) + 8 * (super::raster::MAX_SIDE as usize).pow(2);

#[derive(Clone, Copy, Default, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Action {
    #[default]
    Generate,
    Edit,
}

impl Action {
    pub(crate) fn is_generation(&self) -> bool {
        matches!(self, Self::Generate)
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Generate => "generate",
            Self::Edit => "edit",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Preset {
    #[default]
    Square,
    Landscape,
    Portrait,
    #[serde(rename = "square_2k")]
    Square2k,
}

impl Preset {
    pub(crate) fn is_square(&self) -> bool {
        *self == Self::Square
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Square => "square",
            Self::Landscape => "landscape",
            Self::Portrait => "portrait",
            Self::Square2k => "square_2k",
        }
    }

    fn aspect_ratio(self) -> &'static str {
        match self {
            Self::Square | Self::Square2k => "1:1",
            Self::Landscape => "3:2",
            Self::Portrait => "2:3",
        }
    }

    pub(super) fn gpt_dimensions(self) -> Dimensions {
        match self {
            Self::Square => Dimensions::new(1024, 1024),
            Self::Landscape => Dimensions::new(1536, 1024),
            Self::Portrait => Dimensions::new(1024, 1536),
            Self::Square2k => Dimensions::new(2048, 2048),
        }
    }

    fn gemini_dimensions(self) -> Dimensions {
        match self {
            Self::Landscape => Dimensions::new(1264, 848),
            Self::Portrait => Dimensions::new(848, 1264),
            _ => self.gpt_dimensions(),
        }
    }

    fn accepts_grok(self, Dimensions { width, height }: Dimensions) -> bool {
        // The native API specifies the tier and aspect ratio, not exact pixel
        // pairs. Allow raster rounding at qualification, then pin the observed size.
        let long = width.max(height);
        let short = width.min(height);
        match self {
            Self::Square => width == height && (960..=1024).contains(&long),
            Self::Square2k => width == height && (1920..=2048).contains(&long),
            Self::Landscape | Self::Portrait => {
                (width > height) == (self == Self::Landscape)
                    && (960..=1536).contains(&long)
                    && (2 * long).abs_diff(3 * short) <= 64
            }
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum OutputSize {
    LegacySquare,
    Qualify(Preset),
    Qualified(Dimensions),
}

impl OutputSize {
    fn accepts(self, model: Model, size: Dimensions) -> bool {
        match self {
            Self::LegacySquare => size.width == size.height && size.width <= 1024,
            Self::Qualified(expected) => size == expected,
            Self::Qualify(preset) => match model {
                Model::GptImage => size == preset.gpt_dimensions(),
                Model::NanoBanana => size == preset.gemini_dimensions(),
                Model::GrokImagine => preset.accepts_grok(size),
            },
        }
    }
}

pub(crate) struct InputImage {
    bytes: Vec<u8>,
    mime: &'static str,
}

impl InputImage {
    pub(super) fn data_url(&self) -> String {
        data_url(self.mime, STANDARD.encode(&self.bytes))
    }

    pub(super) const MAX_BYTES: usize = MAX_IMAGE_BYTES;

    pub(super) fn checked(bytes: Vec<u8>) -> Option<Self> {
        if bytes.len() > Self::MAX_BYTES {
            return None;
        }
        let (mime, _) = super::raster::inspect(&bytes, |_| true)?;
        Some(Self { bytes, mime })
    }

    pub(super) fn digest(&self) -> ring::digest::Digest {
        ring::digest::digest(&ring::digest::SHA256, &self.bytes)
    }

    pub(crate) fn probe() -> Result<Self, png::EncodingError> {
        let side = super::raster::MAX_SIDE;
        let mut pixels = vec![240; (side * side) as usize];
        for row in pixels.chunks_exact_mut(side as usize) {
            row[..side as usize / 2].fill(96);
        }
        Ok(Self {
            bytes: super::raster::encode_gray_png(side, side, &pixels)?,
            mime: "image/png",
        })
    }
}

#[derive(Clone, Copy, Deserialize, Serialize)]
pub(crate) enum Model {
    #[serde(rename = "gpt-image-2.6-sunburst")]
    GptImage,
    #[serde(rename = "gemini-nano-banana-2.1")]
    NanoBanana,
    #[serde(rename = "grok-imagine-image-2.0")]
    GrokImagine,
}

impl Model {
    pub(super) fn id(self) -> &'static str {
        match self {
            Self::GptImage => "gpt-image-2.6-sunburst",
            Self::NanoBanana => "gemini-nano-banana-2.1",
            Self::GrokImagine => "grok-imagine-image-2.0",
        }
    }

    pub(crate) fn accepts(self, endpoint: &str, direct: bool) -> bool {
        if direct {
            return endpoint
                == match self {
                    Self::GptImage => "https://api.openai.com/v1",
                    Self::NanoBanana => "https://generativelanguage.googleapis.com/v1beta",
                    Self::GrokImagine => "https://api.x.ai/v1",
                };
        }
        // The shared transport has already checked the literal loopback URL.
        endpoint.ends_with(match self {
            Self::NanoBanana => "/v1beta",
            _ => "/v1",
        })
    }

    pub(crate) fn prepare(
        self,
        client: &Client,
        source: &ProviderSource,
        prompt: &str,
        reference: Option<&InputImage>,
        preset: Preset,
    ) -> Option<Request> {
        let (key_header, credential) =
            source_api_key_header(source.wire_api, &source.api_key).ok()?;
        let model = self.id();
        let base = &source.base_url;
        let endpoint = match self {
            Self::NanoBanana => format!("{base}/models/{model}:generateContent"),
            Self::GptImage | Self::GrokImagine => {
                let path = if reference.is_some() {
                    "edits"
                } else {
                    "generations"
                };
                format!("{base}/images/{path}")
            }
        };
        let image = reference.map(|image| (image.mime, STANDARD.encode(&image.bytes)));
        let body = match self {
            Self::GptImage => gpt_request(
                model,
                prompt,
                preset,
                image.map(|(mime, data)| data_url(mime, data)),
            ),
            Self::NanoBanana => {
                let image_size = if preset == Preset::Square2k {
                    "2K"
                } else {
                    "1K"
                };
                let mut parts = vec![json!({"text":prompt})];
                if let Some((mime, data)) = image {
                    parts.push(json!({"inlineData":{"mimeType":mime,"data":data}}));
                }
                json!({"contents":[{"role":"user","parts":parts}],
                    "generationConfig":{"responseModalities":["IMAGE"],
                        "imageConfig":{"aspectRatio":preset.aspect_ratio(),"imageSize":image_size},
                        "thinkingConfig":{"thinkingLevel":"MINIMAL"}}})
            }
            Self::GrokImagine => {
                let quality = if image.is_some() { "medium" } else { "low" };
                let resolution = if preset == Preset::Square2k {
                    "2k"
                } else {
                    "1k"
                };
                let mut body = json!({"model":model,"prompt":prompt,"n":1,
                    "aspect_ratio":preset.aspect_ratio(),"resolution":resolution,"quality":quality,"response_format":"b64_json"});
                if let Some((mime, data)) = image {
                    body["image"] = json!({"url":data_url(mime, data),"type":"image_url"});
                }
                body
            }
        };
        client
            .post(endpoint)
            .header(key_header, credential)
            .json(&body)
            .timeout(DEADLINE)
            .build()
            .ok()
    }
}

pub(super) fn gpt_request(
    model: &str,
    prompt: &str,
    preset: Preset,
    image: Option<String>,
) -> Value {
    let Dimensions { width, height } = preset.gpt_dimensions();
    let mut body = json!({"model":model,"prompt":prompt,"n":1,
        "size":format!("{width}x{height}"),"quality":"medium","output_format":"png"});
    if let Some(url) = image {
        body["images"] = json!([{"image_url":url}]);
    }
    body
}

fn data_url(mime: &str, data: String) -> String {
    format!("data:{mime};base64,{data}")
}

#[derive(Serialize)]
pub(crate) struct Image {
    b64_json: String,
    mime_type: &'static str,
    #[serde(flatten)]
    pub(crate) dimensions: Dimensions,
}

impl Image {
    fn checked(data: &str, declared: Option<&str>, model: Model, size: OutputSize) -> Option<Self> {
        if data.len() > MAX_IMAGE_BYTES.div_ceil(3) * 4 {
            return None;
        }
        let bytes = STANDARD.decode(data).ok()?;
        if bytes.len() > MAX_IMAGE_BYTES {
            return None;
        }
        let (mime_type, dimensions) = super::raster::inspect(&bytes, |d| size.accepts(model, d))?;
        declared.is_none_or(|kind| kind == mime_type).then(|| Self {
            b64_json: data.into(),
            mime_type,
            dimensions,
        })
    }
}

pub(crate) enum Reply {
    Image(Image),
    Rejected(Option<zenith_relay_core::gateway::hosted::HostedServiceIssue>),
    Unknown,
}

pub(crate) async fn execute(
    model: Model,
    client: &Client,
    request: Request,
    size: OutputSize,
) -> Reply {
    use zenith_relay_core::gateway::hosted::{HostedExecutionError, HostedServiceIssue};
    let Ok(response) = client.execute(request).await else {
        return Reply::Unknown;
    };
    match response.status().as_u16() {
        200 => {}
        429 => {
            let error = HostedExecutionError::read_limit(response).await;
            return Reply::Rejected(error.service_issue());
        }
        status @ (400 | 401 | 403 | 404 | 422) => {
            return Reply::Rejected(HostedServiceIssue::from_status(status));
        }
        _ => return Reply::Unknown,
    }
    let Ok(bytes) = zenith_relay_core::collect_limited(response, MAX_JSON_BYTES).await else {
        return Reply::Unknown;
    };
    tokio::task::spawn_blocking(move || {
        serde_json::from_slice(&bytes).map_or(Reply::Unknown, |body| decode(model, &body, size))
    })
    .await
    .unwrap_or(Reply::Unknown)
}

fn decode(model: Model, body: &Value, size: OutputSize) -> Reply {
    let image = if matches!(model, Model::NanoBanana) {
        gemini_image(body, size)
    } else {
        body["data"]
            .as_array()
            .and_then(|items| match items.as_slice() {
                [image] => Image::checked(
                    image["b64_json"].as_str()?,
                    image["mime_type"].as_str(),
                    model,
                    size,
                ),
                _ => None,
            })
    };
    if let Some(image) = image {
        if matches!(model, Model::GptImage) && image.mime_type != "image/png" {
            return Reply::Unknown;
        }
        return Reply::Image(image);
    }
    if matches!(model, Model::NanoBanana)
        && (matches!(
            body["promptFeedback"]["blockReason"].as_str(),
            Some("SAFETY" | "BLOCKLIST" | "PROHIBITED_CONTENT" | "IMAGE_SAFETY")
        ) || matches!(
            body["candidates"][0]["finishReason"].as_str(),
            Some(
                "SAFETY"
                    | "IMAGE_SAFETY"
                    | "IMAGE_PROHIBITED_CONTENT"
                    | "IMAGE_RECITATION"
                    | "NO_IMAGE"
            )
        ))
    {
        return Reply::Rejected(None);
    }
    Reply::Unknown
}

fn gemini_image(body: &Value, size: OutputSize) -> Option<Image> {
    let [candidate] = body["candidates"].as_array()?.as_slice() else {
        return None;
    };
    if candidate["finishReason"] != "STOP" {
        return None;
    }
    let mut images = candidate["content"]["parts"]
        .as_array()?
        .iter()
        .filter(|part| part["thought"] != true)
        .filter_map(|part| part.get("inlineData"));
    let blob = images.next()?;
    if images.next().is_some() {
        return None;
    }
    Image::checked(
        blob["data"].as_str()?,
        Some(blob["mimeType"].as_str()?),
        Model::NanoBanana,
        size,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAAAXNSR0IArs4c6QAAAARnQU1BAACxjwv8YQUAAAAJcEhZcwAADsMAAA7DAcdvqGQAAAANSURBVBhXY1DOdPoPAANPAc7xwdWoAAAAAElFTkSuQmCC";

    #[test]
    fn one_raster_image_not_a_url_or_unfinished_result() {
        let decode = |model, body: &Value| super::decode(model, body, OutputSize::LegacySquare);
        let png = json!({"b64_json":PNG});
        assert!(matches!(
            decode(Model::GptImage, &json!({"data":[png]})),
            Reply::Image(_)
        ));
        for body in [
            json!({"data":[png,png]}),
            json!({"data":[{"url":"https://example.invalid/image.png"}]}),
            json!({"data":[{"b64_json":PNG,"mime_type":"text/html"}]}),
            json!({"data":[{"b64_json":"PGh0bWw+"}]}),
        ] {
            assert!(matches!(decode(Model::GptImage, &body), Reply::Unknown));
        }
        let mut gemini = json!({"candidates":[{"finishReason":"STOP","content":{"parts":[
            {"inlineData":{"mimeType":"image/png","data":"partial"},"thought":true},
            {"inlineData":{"mimeType":"image/png","data":PNG}},
        ]}}]});
        assert!(matches!(
            decode(Model::NanoBanana, &gemini),
            Reply::Image(_)
        ));
        gemini["candidates"][0]["finishReason"] = "MAX_TOKENS".into();
        assert!(matches!(decode(Model::NanoBanana, &gemini), Reply::Unknown));
        gemini["candidates"][0]["finishReason"] = "IMAGE_SAFETY".into();
        assert!(matches!(
            decode(Model::NanoBanana, &gemini),
            Reply::Rejected(None)
        ));
    }

    #[test]
    fn qualification_distinguishes_orientation_and_resolution() {
        use Model::*;
        use Preset::*;
        let accepts = |model, preset, width, height| {
            OutputSize::Qualify(preset).accepts(model, Dimensions::new(width, height))
        };
        for (model, preset, width, height) in [
            (GptImage, Landscape, 1536, 1024),
            (GptImage, Portrait, 1024, 1536),
            (NanoBanana, Landscape, 1264, 848),
            (NanoBanana, Portrait, 848, 1264),
            (GrokImagine, Landscape, 1248, 832),
            (GrokImagine, Portrait, 832, 1248),
        ] {
            assert!(accepts(model, preset, width, height));
            assert!(!accepts(model, preset, height, width));
            assert!(!accepts(model, preset, 1024, 1024));
        }
        for model in [GptImage, NanoBanana, GrokImagine] {
            assert!(accepts(model, Square, 1024, 1024));
            assert!(accepts(model, Square2k, 2048, 2048));
            assert!(!accepts(model, Square2k, 1024, 1024));
            assert!(!accepts(model, Square, 2048, 2048));
        }
        let png = json!({"data":[{"b64_json":PNG}]});
        assert!(matches!(
            decode(GptImage, &png, OutputSize::Qualified(Dimensions::new(2, 2))),
            Reply::Unknown
        ));
    }

    #[test]
    fn all_presets_use_the_native_size_fields_for_generation_and_edits() {
        let client = Client::new();
        let mut source = ProviderSource {
            id: "fixture".into(),
            name: "fixture".into(),
            base_url: "http://127.0.0.1:1/fake".into(),
            api_key: "fixture-images".into(),
            wire_api: zenith_relay_core::WireApi::Responses,
            models: vec![],
            proxy_url: None,
        };
        let reference = InputImage::checked(STANDARD.decode(PNG).unwrap()).unwrap();
        for (preset, size, ratio, gemini_tier, grok_tier) in [
            (Preset::Square, "1024x1024", "1:1", "1K", "1k"),
            (Preset::Landscape, "1536x1024", "3:2", "1K", "1k"),
            (Preset::Portrait, "1024x1536", "2:3", "1K", "1k"),
            (Preset::Square2k, "2048x2048", "1:1", "2K", "2k"),
        ] {
            for model in [Model::GptImage, Model::NanoBanana, Model::GrokImagine] {
                let gemini = matches!(model, Model::NanoBanana);
                source.wire_api = if gemini {
                    zenith_relay_core::WireApi::Gemini
                } else {
                    zenith_relay_core::WireApi::Responses
                };
                for reference in [None, Some(&reference)] {
                    let req = model
                        .prepare(&client, &source, "fern", reference, preset)
                        .unwrap();
                    let body: Value =
                        serde_json::from_slice(req.body().unwrap().as_bytes().unwrap()).unwrap();
                    match model {
                        Model::GptImage => assert_eq!(body["size"], size),
                        Model::NanoBanana => assert_eq!(
                            body["generationConfig"]["imageConfig"],
                            json!({"aspectRatio":ratio,"imageSize":gemini_tier})
                        ),
                        Model::GrokImagine => {
                            assert_eq!(body["aspect_ratio"], ratio);
                            assert_eq!(body["resolution"], grok_tier);
                        }
                    }
                    let headers = req.headers();
                    if gemini {
                        assert!(req.url().path().ends_with(":generateContent"));
                        assert_eq!(headers["x-goog-api-key"], "fixture-images");
                        assert!(headers["x-goog-api-key"].is_sensitive());
                        assert!(!headers.contains_key("authorization"));
                    } else {
                        let endpoint = if reference.is_some() {
                            "/edits"
                        } else {
                            "/generations"
                        };
                        assert!(req.url().path().ends_with(endpoint));
                        assert_eq!(headers["authorization"], "Bearer fixture-images");
                        assert!(headers["authorization"].is_sensitive());
                        assert!(!headers.contains_key("x-goog-api-key"));
                    }
                }
            }
        }
    }
}
