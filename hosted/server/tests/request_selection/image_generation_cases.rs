use super::{
    customer_reader::{Reader, setup_reader},
    refund_race::{OWNER, owner_session},
    *,
};
use axum::{extract::Path, http::Uri};
use base64::{Engine, engine::general_purpose::STANDARD};

const GPT: &str = "gpt-image-2.6-sunburst";
const GEMINI: &str = "gemini-nano-banana-2.1";
const GROK: &str = "grok-imagine-image-2.0";
const PROMPT: &str = "Fixture: a small fern";
const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAAAXNSR0IArs4c6QAAAARnQU1BAACxjwv8YQUAAAAJcEhZcwAADsMAAA7DAcdvqGQAAAANSURBVBhXY1DOdPoPAANPAc7xwdWoAAAAAElFTkSuQmCC";
const JPEG: &str = include_str!("../support/image-pixel-jpeg.b64");
const SALE: i64 = 50_000;
const EDIT_SALE: i64 = 70_000;
const PURCHASE_BOUND: i64 = 20_000;

async fn check_image_economics(f: &Fixture, source: Uuid, confirmed: bool) {
    let data: Value = sqlx::query_scalar(
        "SELECT relay_hosted.owner_economics($1,$2,date_trunc('month',now() AT TIME ZONE 'UTC')::date)",
    )
    .bind(ORIGIN)
    .bind(OWNER)
    .fetch_one(&f.admin)
    .await
    .unwrap();
    let cost = if confirmed {
        1001 + PURCHASE_BOUND
    } else {
        1000
    };
    let finance: Value =
        sqlx::query_scalar("SELECT relay_hosted.owner_usage_overview($1,$2,24,$3)->'finance'->23")
            .bind(ORIGIN)
            .bind(OWNER)
            .bind(GPT)
            .fetch_one(&f.admin)
            .await
            .unwrap();
    assert_eq!(finance["revenue"], SALE.to_string());
    assert_eq!(
        finance["expense"],
        if confirmed {
            json!(cost.to_string())
        } else {
            Value::Null
        }
    );
    assert_eq!(data["purchase"], cost.to_string());
    assert_eq!(data["accounted_margin"], (SALE - cost).to_string());
    assert_eq!(
        data["outstanding"],
        (if confirmed { 0 } else { PURCHASE_BOUND }).to_string()
    );
    assert_eq!(data["breakdown"].as_array().unwrap().len(), 3);
    for row in data["breakdown"].as_array().unwrap() {
        assert_eq!(row["purchase"], cost.to_string());
        assert_eq!(row["probes"], "1000");
        assert_eq!(row["revenue"], SALE.to_string());
        assert_eq!(row["missing"], if confirmed { "0" } else { "1" });
        match row["kind"].as_str().unwrap() {
            "source" => assert_eq!(row["key"], json!(source)),
            "model" => assert_eq!(row["key"], GPT),
            "day" => assert_eq!(row["key"].as_str().unwrap().len(), 10),
            _ => panic!("unexpected dimension"),
        }
    }
}

#[derive(Default)]
struct Supplier {
    sends: AtomicUsize,
    reply: AtomicUsize,
    square_side: AtomicUsize,
    qualifying: AtomicBool,
    gemini_edit: AtomicBool,
    entered: tokio::sync::Notify,
    proceed: tokio::sync::Notify,
}

async fn image(
    State(s): State<Arc<Supplier>>,
    uri: Uri,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    assert_eq!(headers["authorization"], "Bearer fixture-images");
    assert!(!headers.contains_key("idempotency-key"));
    let model = body["model"].as_str().unwrap();
    let edit = uri.path() == "/v1/images/edits";
    let qualifying = s.qualifying.load(SeqCst);
    let prompt = match (edit, qualifying) {
        (true, true) => "Replace the grey side with green, preserving the white side.",
        (false, true) => "A single green fern centered on plain white paper.",
        _ => PROMPT,
    };
    let side = s.square_side.load(SeqCst);
    let mut expected = match model {
        GPT => {
            let size = side.max(1024);
            json!({"model":GPT,"prompt":prompt,"n":1,"size":format!("{size}x{size}"),"quality":"medium","output_format":"png"})
        }
        GROK => {
            let quality = if edit { "medium" } else { "low" };
            json!({"model":GROK,"prompt":prompt,"n":1,"aspect_ratio":"1:1","resolution":"1k","quality":quality,"response_format":"b64_json"})
        }
        _ => panic!("unexpected model"),
    };
    if edit {
        if qualifying || side == 2048 {
            let url = body["images"][0]["image_url"].as_str().unwrap();
            let reference = STANDARD
                .decode(url.strip_prefix("data:image/png;base64,").unwrap())
                .unwrap();
            let mut decoder = png::Decoder::new(std::io::Cursor::new(reference));
            let info = decoder.read_header_info().unwrap();
            assert_eq!((info.width, info.height), (2048, 2048));
            expected["images"] = json!([{"image_url":url}]);
        } else if model == GPT {
            expected["images"] = json!([{"image_url":format!("data:image/png;base64,{PNG}")}]);
        } else {
            expected["image"] =
                json!({"type":"image_url","url":format!("data:image/jpeg;base64,{}", JPEG.trim())});
        }
    }
    assert_eq!(body, expected);
    s.sends.fetch_add(1, SeqCst);
    match s.reply.load(SeqCst) {
        1 => return axum::http::StatusCode::UNPROCESSABLE_ENTITY.into_response(),
        2 => {
            return Json(json!({"data":[{"url":"https://example.invalid/not-fetched.png"}]}))
                .into_response();
        }
        3 => {
            s.entered.notify_one();
            s.proceed.notified().await;
        }
        _ => {}
    }
    let encoded = if model == GROK {
        JPEG.trim().to_owned()
    } else if side > 0 && s.reply.load(SeqCst) != 4 {
        let mut bytes = Vec::new();
        let mut encoder = png::Encoder::new(&mut bytes, side as u32, side as u32);
        encoder.set_color(png::ColorType::Rgba);
        let mut writer = encoder.write_header().unwrap();
        writer
            .write_image_data(&vec![120; 4 * side * side])
            .unwrap();
        writer.finish().unwrap();
        STANDARD.encode(bytes)
    } else {
        PNG.to_owned()
    };
    Json(json!({"data":[{"b64_json":encoded}], "private": "not forwarded"})).into_response()
}

async fn gemini(
    State(s): State<Arc<Supplier>>,
    Path(action): Path<String>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Json<Value> {
    assert_eq!(action, format!("{GEMINI}:generateContent"));
    assert_eq!(headers["x-goog-api-key"], "fixture-images");
    assert!(!headers.contains_key("authorization"));
    assert!(!headers.contains_key("idempotency-key"));
    let mut parts = vec![json!({"text":PROMPT})];
    if s.gemini_edit.load(SeqCst) {
        parts.push(json!({"inlineData":{"mimeType":"image/png","data":PNG}}));
    }
    assert_eq!(
        body,
        json!({"contents":[{"role":"user","parts":parts}],
        "generationConfig":{"responseModalities":["IMAGE"],"imageConfig":{"aspectRatio":"1:1","imageSize":"1K"},
            "thinkingConfig":{"thinkingLevel":"MINIMAL"}}})
    );
    s.sends.fetch_add(1, SeqCst);
    Json(
        json!({"candidates":[{"finishReason":"STOP","content":{"parts":[
        {"inlineData":{"mimeType":"image/png","data":"thought"},"thought":true},
        {"inlineData":{"mimeType":"image/png","data":PNG}}]}}]}),
    )
}

async fn publish_image(
    f: &Fixture,
    source: Uuid,
    supplier: &Listener,
    model: &str,
    seconds: i32,
) -> Uuid {
    publish_profile(f, source, supplier, model, seconds, "generate").await
}

async fn publish_profile(
    f: &Fixture,
    source: Uuid,
    supplier: &Listener,
    model: &str,
    seconds: i32,
    action: &str,
) -> Uuid {
    let version = if model == GEMINI { "v1beta" } else { "v1" };
    let price = if action == "edit" { EDIT_SALE } else { SALE };
    // Seed the pre-preset offer shape; the operator tests qualify measured sizes.
    sqlx::query_scalar("SELECT relay_hosted.publish_image_offer(gen_random_uuid(),$1,$2,$3,$4,$5,1,0,false,NULL,$6,$7,now(),now()+$8*interval '1 second',$9,'square',NULL,NULL)")
        .bind(&f.origin).bind(f.scope).bind(source).bind(format!("{}/{version}", supplier.url))
        .bind(model).bind(price).bind(PURCHASE_BOUND).bind(seconds).bind(action).fetch_one(&f.admin).await.unwrap()
}

fn submit(
    f: &Fixture,
    token: &str,
    op: &str,
    model: &str,
    prompt: &str,
) -> reqwest::RequestBuilder {
    f.http
        .post(format!("{}/v1/images/generations", f.server.url))
        .bearer_auth(token)
        .header("Idempotency-Key", op)
        .json(&json!({"model":model,"prompt":prompt}))
}

async fn status(f: &Fixture, token: &str, id: Uuid) -> reqwest::Response {
    f.http
        .get(format!(
            "{}/api/hosted/v1/requests/{id}/status",
            f.server.url
        ))
        .bearer_auth(token)
        .send()
        .await
        .unwrap()
}

async fn catalog(f: &Fixture) -> Value {
    catalog_query(f, "").await
}

async fn catalog_query(f: &Fixture, query: &str) -> Value {
    f.http
        .get(format!("{}/v1/images/models{query}", f.server.url))
        .bearer_auth(&f.bearer)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap()
}

async fn wallet(f: &Fixture) -> (i64, i64) {
    sqlx::query_as("SELECT available_micro_usd,reserved_micro_usd FROM relay_hosted.wallets WHERE workspace_id=$1")
        .bind(f.space).fetch_one(&f.admin).await.unwrap()
}

pub(super) fn edit_form(
    f: &Fixture,
    op: &str,
    model: &str,
    parts: &[(&str, &[u8])],
    boundary: &str,
) -> reqwest::RequestBuilder {
    edit_form_with_preset(f, op, model, parts, boundary, None)
}

fn edit_form_with_preset(
    f: &Fixture,
    op: &str,
    model: &str,
    parts: &[(&str, &[u8])],
    boundary: &str,
    preset: Option<&str>,
) -> reqwest::RequestBuilder {
    let mut body = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"model\"\r\n\r\n{model}\r\n\
         --{boundary}\r\nContent-Disposition: form-data; name=\"prompt\"\r\n\r\n{PROMPT}\r\n"
    )
    .into_bytes();
    if let Some(preset) = preset {
        body.extend_from_slice(
            format!("--{boundary}\r\nContent-Disposition: form-data; name=\"preset\"\r\n\r\n{preset}\r\n").as_bytes(),
        );
    }
    for (name, bytes) in parts {
        body.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"; filename=\"{boundary}.png\"\r\n\
                 Content-Type: application/octet-stream\r\n\r\n"
            )
            .as_bytes(),
        );
        body.extend_from_slice(bytes);
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    f.http
        .post(format!("{}/v1/images/edits", f.server.url))
        .bearer_auth(&f.bearer)
        .header("Idempotency-Key", op)
        .header(
            "Content-Type",
            format!("multipart/form-data; boundary={boundary}"),
        )
        .body(body)
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn image_model_policy_fences_a_previously_selected_offer() {
    let f = Fixture::new().await;
    owner_session(&f.admin).await;
    setup_reader(&f).await;
    let reader = Reader::new(&f, f.space, 70).await;
    let state = Arc::new(Supplier::default());
    let supplier = Listener::start(
        Router::new()
            .route("/v1/images/generations", post(image))
            .with_state(state.clone()),
    )
    .await;
    let source = Uuid::new_v4();
    f.vault
        .put(source, Purpose::Provider, 0, b"fixture-images")
        .await
        .unwrap();
    limit(&f.admin, source, Some(4 * PURCHASE_BOUND)).await;
    let selected = publish_image(&f, source, &supplier, GPT, 300).await;
    let proof = digest(&SHA256, f.bearer.as_bytes());
    let pool = &reader.pool;
    let claim = || {
        sqlx::query_scalar::<_, Value>(
            "SELECT relay_hosted.claim_image_request($1,$2,$3,$4,$4,$4,$5,100,'generate')",
        )
        .bind(ORIGIN)
        .bind(f.key)
        .bind(proof.as_ref())
        .bind(SEAL)
        .bind(selected)
        .fetch_one(&f.worker)
    };
    assert_eq!(reader.key_models().await["items"], json!([MODEL, GPT]));
    assert_eq!(catalog(&f).await["data"][0]["id"], GPT);

    assert_eq!(
        reader
            .change_key_models(pool, f.key, 0, Some(&[MODEL]))
            .await
            .0,
        "updated"
    );
    assert_eq!(claim().await.unwrap()["result"], "unoffered");
    assert_eq!(catalog(&f).await["data"], json!([]));
    assert_eq!(
        submit(&f, &f.bearer, "blocked-image-model", GPT, PROMPT)
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    assert_eq!(
        reader
            .change_key_models(pool, f.key, 1, Some(&[GPT]))
            .await
            .0,
        "updated"
    );
    assert!(!f.listed().await);
    assert_eq!(catalog(&f).await["data"][0]["id"], GPT);

    let pool_access = |revision: i64, enabled: bool| {
        sqlx::query_scalar::<_, Value>(
            "SELECT relay_hosted.change_text_pool_model_access($1,$2,$3,$4,$5)",
        )
        .bind(ORIGIN)
        .bind(OWNER)
        .bind(GPT)
        .bind(revision)
        .bind(enabled)
        .fetch_one(pool)
    };
    assert_eq!(
        pool_access(0, false).await.unwrap(),
        json!({"enabled":false,"revision":"1"})
    );
    assert_eq!(claim().await.unwrap()["result"], "unoffered");
    assert_eq!(catalog(&f).await["data"], json!([]));
    assert_eq!(wallet(&f).await, (CREDIT, 0));
    assert_eq!(state.sends.load(SeqCst), 0);
    assert_eq!(
        pool_access(1, true).await.unwrap(),
        json!({"enabled":true,"revision":"2"})
    );

    let run = || submit(&f, &f.bearer, "allowed-image-model", GPT, PROMPT).send();
    let result = run().await.unwrap();
    assert_eq!(result.status(), 200);
    let id = request_id(&result);
    assert_eq!(
        reader
            .change_key_models(pool, f.key, 2, Some(&[MODEL]))
            .await
            .0,
        "updated"
    );
    let repeated = run().await.unwrap();
    assert_eq!(repeated.status(), 409);
    assert_eq!(request_id(&repeated), id);
    let receipt: Value = status(&f, &f.bearer, id)
        .await
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(receipt["data"]["charge_micro_usd"], SALE.to_string());
    assert_eq!(wallet(&f).await, (CREDIT - SALE, 0));
    assert_eq!(state.sends.load(SeqCst), 1);
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL binaries"]
async fn image_edits_require_their_own_offers_and_bind_the_uploaded_bytes() {
    let f = Fixture::new().await;
    let s = Arc::new(Supplier::default());
    s.gemini_edit.store(true, SeqCst);
    let supplier = Listener::start(
        Router::new()
            .route("/v1/images/edits", post(image))
            .route("/v1beta/models/{action}", post(gemini))
            .with_state(s.clone()),
    )
    .await;
    let source = Uuid::new_v4();
    f.vault
        .put(source, Purpose::Provider, 0, b"fixture-images")
        .await
        .unwrap();
    limit(&f.admin, source, Some(8 * PURCHASE_BOUND)).await;
    publish_image(&f, source, &supplier, GPT, 300).await;
    let png = STANDARD.decode(PNG).unwrap();
    let jpeg = STANDARD.decode(JPEG.trim()).unwrap();
    let form = |op, model| edit_form(&f, op, model, &[("image", &png)], "input-multipart");
    let unoffered = form("unoffered", GPT).send().await.unwrap();
    assert_eq!(unoffered.status(), 403);
    assert_eq!(
        catalog_query(&f, "?operation=edit").await["data"],
        json!([])
    );

    for model in [GPT, GEMINI, GROK] {
        publish_profile(&f, source, &supplier, model, 300, "edit").await;
    }
    let generated = catalog(&f).await;
    assert_eq!(generated["data"].as_array().unwrap().len(), 1);
    assert_eq!(
        generated["data"][0]["price_micro_usd_per_image"],
        SALE.to_string()
    );
    let edited = catalog_query(&f, "?operation=edit").await;
    assert_eq!(edited["data"].as_array().unwrap().len(), 3);
    for offer in edited["data"].as_array().unwrap() {
        assert_eq!(offer["price_micro_usd_per_image"], EDIT_SALE.to_string());
    }
    for (parts, code) in [
        (vec![], 400),
        (vec![("image", b"https://example.invalid/" as &[u8])], 400),
        (vec![("image", &png), ("image[]", &png)], 400),
        (vec![("image", &png), ("mask", &png)], 400),
    ] {
        let result = edit_form(&f, "invalid", GPT, &parts, "invalid-image")
            .send()
            .await
            .unwrap();
        assert_eq!(result.status(), code);
    }
    let too_large = vec![b'x'; 8 * 1024 * 1024 + 1];
    let result = edit_form(&f, "oversize", GPT, &[("image", &too_large)], "over-limit")
        .send()
        .await
        .unwrap();
    assert_eq!(result.status(), 413);
    assert_eq!(wallet(&f).await, (CREDIT, 0));
    assert_eq!(s.sends.load(SeqCst), 0);

    for (model, file) in [(GPT, &png), (GEMINI, &png), (GROK, &jpeg)] {
        let result = edit_form(&f, model, model, &[("image", file)], "first-form")
            .send()
            .await
            .unwrap();
        assert_eq!(result.status(), 200, "{model}: {result:?}");
        let rid = request_id(&result);
        let payload: Value = result.json().await.unwrap();
        let want = if model == GROK {
            (JPEG.trim(), "image/jpeg")
        } else {
            (PNG, "image/png")
        };
        assert_eq!(
            payload["data"],
            json!([{"b64_json":want.0,"mime_type":want.1,"width":1,"height":1}])
        );
        let receipt: Value = status(&f, &f.bearer, rid).await.json().await.unwrap();
        assert_eq!(receipt["data"]["operation"], "image_edit");
        assert_eq!(receipt["data"]["image_count"], 1);
        assert_eq!(receipt["data"]["charge_micro_usd"], EDIT_SALE.to_string());
        let repeated = edit_form(&f, model, model, &[("image[]", file)], "other-form")
            .send()
            .await
            .unwrap();
        assert_eq!(repeated.status(), 409);
        assert_eq!(request_id(&repeated), rid);
    }
    let changed = edit_form(&f, GPT, GPT, &[("image", &jpeg)], "changed-image")
        .send()
        .await
        .unwrap();
    assert_eq!(changed.status(), 409);
    assert_eq!(
        changed.json::<Value>().await.unwrap()["error"]["code"],
        "relay_idempotency_conflict"
    );
    let other_operation = submit(&f, &f.bearer, GPT, GPT, PROMPT)
        .send()
        .await
        .unwrap();
    assert_eq!(other_operation.status(), 409);
    assert!(!other_operation.headers().contains_key("x-request-id"));
    assert_eq!(wallet(&f).await, (CREDIT - 3 * EDIT_SALE, 0));
    assert_eq!(s.sends.load(SeqCst), 3);

    s.reply.store(1, SeqCst);
    let rejected = form("reject-edit", GPT).send().await.unwrap();
    assert_eq!(rejected.status(), 502);
    let receipt: Value = status(&f, &f.bearer, request_id(&rejected))
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(receipt["data"]["accounting"], "released");
    assert_eq!(wallet(&f).await, (CREDIT - 3 * EDIT_SALE, 0));
    s.reply.store(2, SeqCst);
    let unknown = form("unknown-edit", GPT).send().await.unwrap();
    assert_eq!(unknown.status(), 503);
    let rid = request_id(&unknown);
    let repeated = form("unknown-edit", GPT).send().await.unwrap();
    assert_eq!(repeated.status(), 409);
    assert_eq!(request_id(&repeated), rid);
    assert_eq!(wallet(&f).await, (CREDIT - 4 * EDIT_SALE, EDIT_SALE));
    assert_eq!(s.sends.load(SeqCst), 5);
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL binaries"]
async fn image_generation_is_scoped_metered_and_idempotent() {
    let f = Fixture::new().await;
    let s = Arc::new(Supplier::default());
    let supplier = Listener::start(
        Router::new()
            .route("/v1/images/generations", post(image))
            .route("/v1beta/models/{action}", post(gemini))
            .with_state(s.clone()),
    )
    .await;
    let source = Uuid::new_v4();
    f.vault
        .put(source, Purpose::Provider, 0, b"fixture-images")
        .await
        .unwrap();
    assert_eq!(catalog(&f).await, json!({"object":"list","data":[]}));
    limit(&f.admin, source, Some(PURCHASE_BOUND * 6)).await;
    for model in [GPT, GEMINI, GROK] {
        publish_image(&f, source, &supplier, model, 300).await;
    }
    assert_eq!(catalog(&f).await["data"].as_array().unwrap().len(), 3);
    assert_eq!(
        catalog(&f).await["data"][0]["price_micro_usd_per_image"],
        SALE.to_string()
    );
    let text = f
        .http
        .get(format!("{}/v1/models", f.server.url))
        .bearer_auth(&f.bearer)
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(text["data"].as_array().unwrap().len(), 1);
    assert_eq!(text["data"][0]["id"], MODEL);
    let missing_operation = f
        .http
        .post(format!("{}/v1/images/generations", f.server.url))
        .bearer_auth(&f.bearer)
        .json(&json!({"model":GPT,"prompt":PROMPT}))
        .send()
        .await
        .unwrap();
    assert_eq!(missing_operation.status(), 400);
    let too_large = f
        .http
        .post(format!("{}/v1/images/generations", f.server.url))
        .bearer_auth(&f.bearer)
        .header("Idempotency-Key", "oversize")
        .header("Content-Type", "application/json")
        .body(" ".repeat(65_537))
        .send()
        .await
        .unwrap();
    assert_eq!(too_large.status(), 413);
    sqlx::query("UPDATE relay_hosted.customer_keys SET monthly_limit_micro_usd=$2 WHERE id=$1")
        .bind(f.key)
        .bind(SALE - 1)
        .execute(&f.admin)
        .await
        .unwrap();
    let blocked = submit(&f, &f.bearer, GPT, GPT, PROMPT)
        .send()
        .await
        .unwrap();
    assert_eq!(blocked.status(), 402);
    assert_eq!(blocked.headers()["x-should-retry"], "false");
    assert_eq!(
        blocked.json::<Value>().await.unwrap()["error"]["code"],
        "relay_key_budget_exceeded"
    );
    sqlx::query("UPDATE relay_hosted.customer_keys SET monthly_limit_micro_usd=NULL WHERE id=$1")
        .bind(f.key)
        .execute(&f.admin)
        .await
        .unwrap();
    assert_eq!(wallet(&f).await, (CREDIT, 0));
    assert_eq!(s.sends.load(SeqCst), 0);

    let (_, other_key) = issue(&f.admin, f.scope, f.space).await;
    for (index, model) in [GPT, GEMINI, GROK].into_iter().enumerate() {
        let sent = submit(&f, &f.bearer, model, model, PROMPT)
            .send()
            .await
            .unwrap();
        assert_eq!(sent.status(), 200, "{model}: {sent:?}");
        let rid = request_id(&sent);
        let reply: Value = sent.json().await.unwrap();
        let (encoded, mime) = if model == GROK {
            (JPEG.trim(), "image/jpeg")
        } else {
            (PNG, "image/png")
        };
        assert_eq!(
            reply["data"],
            json!([{"b64_json":encoded,"mime_type":mime,"width":1,"height":1}])
        );
        assert!(reply.get("private").is_none());
        let receipt: Value = status(&f, &f.bearer, rid).await.json().await.unwrap();
        let receipt = &receipt["data"];
        assert_eq!(receipt["operation"], "image_generation");
        assert_eq!(receipt["image_count"], 1);
        assert_eq!(receipt["input_tokens"], Value::Null);
        assert_eq!(receipt["total_tokens"], Value::Null);
        assert_eq!(receipt["accounting"], "settled");
        assert_eq!(receipt["charge_micro_usd"], SALE.to_string());
        let usage: Value = sqlx::query_scalar(
            "SELECT relay_hosted.usage_receipt(r) FROM relay_hosted.text_requests r WHERE r.id=$1",
        )
        .bind(rid)
        .fetch_one(&f.admin)
        .await
        .unwrap();
        assert_eq!(usage["usage_quality"], "unknown");
        for field in ["image_count", "total_tokens", "charge_micro_usd"] {
            assert_eq!(usage[field], receipt[field]);
        }
        assert_eq!(status(&f, &other_key, rid).await.status(), 404);
        let again = submit(&f, &f.bearer, model, model, PROMPT)
            .send()
            .await
            .unwrap();
        assert_eq!(again.status(), 409);
        assert_eq!(request_id(&again), rid);
        let conflict = submit(&f, &f.bearer, model, model, "Changed")
            .send()
            .await
            .unwrap();
        assert_eq!(conflict.status(), 409);
        assert!(!conflict.headers().contains_key("x-request-id"));
        assert_eq!(s.sends.load(SeqCst), index + 1);
    }
    assert_eq!(wallet(&f).await, (CREDIT - 3 * SALE, 0));
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT count(*)=3 AND bool_and(a.source_id=$1 AND a.bound_micro_usd=$2
                AND a.offer_id=r.offer_id AND r.charged=$3)
             FROM relay_hosted.image_purchase_attempts a
             JOIN relay_hosted.text_requests r ON r.id=a.id WHERE r.image_generation"
        )
        .bind(source)
        .bind(PURCHASE_BOUND)
        .bind(SALE)
        .fetch_one(&f.admin)
        .await
        .unwrap()
    );

    s.reply.store(1, SeqCst);
    let rejected = submit(&f, &f.bearer, "rejected", GPT, PROMPT)
        .send()
        .await
        .unwrap();
    assert_eq!(rejected.status(), 502);
    let id = request_id(&rejected);
    let receipt: Value = status(&f, &f.bearer, id).await.json().await.unwrap();
    assert_eq!(receipt["data"]["accounting"], "released");
    assert_eq!(receipt["data"]["charge_micro_usd"], "0");
    assert_eq!(wallet(&f).await, (CREDIT - 3 * SALE, 0));

    s.reply.store(3, SeqCst);
    let request = submit(&f, &f.bearer, "parallel", GPT, PROMPT);
    let running = tokio::spawn(request.send());
    tokio::time::timeout(Duration::from_secs(5), s.entered.notified())
        .await
        .unwrap();
    let duplicate = submit(&f, &f.bearer, "parallel", GPT, PROMPT)
        .send()
        .await
        .unwrap();
    assert_eq!(duplicate.status(), 409);
    assert_eq!(wallet(&f).await, (CREDIT - 4 * SALE, SALE));
    let rid = request_id(&duplicate);
    running.abort();
    assert!(running.await.unwrap_err().is_cancelled());
    s.proceed.notify_one();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let result: Value = status(&f, &f.bearer, rid).await.json().await.unwrap();
            if result["data"]["execution"] == "completed" {
                assert_eq!(result["data"]["charge_micro_usd"], SALE.to_string());
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("the claimed generation settles after disconnect");

    s.reply.store(2, SeqCst);
    let lost = submit(&f, &f.bearer, "unconfirmed", GPT, PROMPT)
        .send()
        .await
        .unwrap();
    assert_eq!(lost.status(), 503);
    let lost_id = request_id(&lost);
    let pending: Value = status(&f, &f.bearer, lost_id).await.json().await.unwrap();
    assert_eq!(pending["data"]["accounting"], "pending");
    assert_eq!(wallet(&f).await, (CREDIT - 5 * SALE, SALE));
    let blocked = submit(&f, &f.bearer, "capacity", GROK, PROMPT)
        .send()
        .await
        .unwrap();
    assert_eq!(blocked.status(), 429);
    assert_eq!(s.sends.load(SeqCst), 6);
    // Move only the synthetic request's deadline into the past.
    sqlx::raw_sql("ALTER TABLE relay_hosted.text_requests DISABLE TRIGGER immutable_text_admission;
        UPDATE relay_hosted.text_requests SET started_at=now()-interval '3 minutes',claim_by=now()-interval '2 minutes',
        close_by=now()-interval '1 minute' WHERE image_generation AND execution='uncertain';
        ALTER TABLE relay_hosted.text_requests ENABLE TRIGGER immutable_text_admission;")
        .execute(&f.admin).await.unwrap();
    inference::reconcile_due(&f.worker).await.unwrap();
    assert_eq!(wallet(&f).await, (CREDIT - 4 * SALE, 0));
    let released: Value = status(&f, &f.bearer, lost_id).await.json().await.unwrap();
    assert_eq!(released["data"]["accounting"], "released");
    assert_eq!(released["data"]["image_count"], Value::Null);

    let bad_key = submit(&f, "not-a-key", "invalid", GROK, PROMPT)
        .send()
        .await
        .unwrap();
    assert_eq!(bad_key.status(), 401);
    let no_retry = submit(&f, &f.bearer, "budget", GROK, PROMPT)
        .send()
        .await
        .unwrap();
    assert_eq!(no_retry.status(), 429);
    publish_image(&f, source, &supplier, GROK, 1).await;
    tokio::time::sleep(Duration::from_millis(1100)).await;
    assert_eq!(catalog(&f).await["data"].as_array().unwrap().len(), 2);
    let expired = submit(&f, &f.bearer, "expired", GROK, PROMPT)
        .send()
        .await
        .unwrap();
    assert_eq!(expired.status(), 403);
    assert_eq!(s.sends.load(SeqCst), 6);
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL binaries"]
async fn image_generation_operator_checks_publication_and_supplier_cost() {
    use zenith_relay_hosted::qualification::images::Operator;
    let f = Fixture::new().await;
    let s = Arc::new(Supplier::default());
    s.square_side.store(1024, SeqCst);
    let supplier = Listener::start(
        Router::new()
            .route("/v1/images/generations", post(image))
            .route("/v1/images/edits", post(image))
            .with_state(s.clone()),
    )
    .await;
    let source = Uuid::new_v4();
    f.vault
        .put(source, Purpose::Provider, 0, b"fixture-images")
        .await
        .unwrap();
    assert!(Operator::open(&f.worker, &f.origin).await.is_err());
    let operator_pool = db::connect(&fixture_config(), &f._cluster.dsn("route_image_operator"))
        .await
        .unwrap();
    let operator = Operator::open(&operator_pool, &f.origin).await.unwrap();
    let op = Uuid::new_v4();
    let file = tempfile::NamedTempFile::new().unwrap();
    let mut profile = json!({
        "operation":op,"scope":f.scope,"source":source,"model":GPT,
        "endpoint":format!("{}/v1",supplier.url),"provider_revision":1,"proxy_revision":0,"uses_proxy":false,
        "price_micro_usd":SALE,"purchase_bound_micro_usd":PURCHASE_BOUND,"valid_for_s":300,
    });
    fs::write(file.path(), profile.to_string()).unwrap();
    let policy = OutboundPolicy::default();
    assert!(
        operator
            .qualify(file.path(), &f.vault, &policy)
            .await
            .is_err()
    );
    assert_eq!(s.sends.load(SeqCst), 0, "probe requires a purchase cap");
    limit(&f.admin, source, Some(3 * PURCHASE_BOUND)).await;
    s.qualifying.store(true, SeqCst);
    assert_eq!(
        operator
            .qualify(file.path(), &f.vault, &policy)
            .await
            .unwrap(),
        op
    );
    assert_eq!(
        operator
            .qualify(file.path(), &f.vault, &policy)
            .await
            .unwrap(),
        op
    );
    assert_eq!(
        s.sends.load(SeqCst),
        1,
        "same operation never reruns a paid probe"
    );
    assert_eq!(catalog(&f).await["data"].as_array().unwrap().len(), 1);
    assert_eq!(
        wallet(&f).await,
        (CREDIT, 0),
        "probe does not involve a customer wallet"
    );
    operator.record_cost(op, 1000).await.unwrap();
    operator.record_cost(op, 1000).await.unwrap();
    assert!(operator.record_cost(op, 2000).await.is_err());

    profile["action"] = json!("edit");
    assert_eq!(
        catalog_query(&f, "?operation=edit").await["data"],
        json!([])
    );
    fs::write(file.path(), profile.to_string()).unwrap();
    assert!(
        operator
            .qualify(file.path(), &f.vault, &policy)
            .await
            .is_err()
    );
    assert_eq!(
        s.sends.load(SeqCst),
        1,
        "the generation probe cannot publish edits"
    );
    let edit_op = Uuid::new_v4();
    profile["operation"] = json!(edit_op);
    profile["price_micro_usd"] = json!(EDIT_SALE);
    fs::write(file.path(), profile.to_string()).unwrap();
    assert_eq!(
        operator
            .qualify(file.path(), &f.vault, &policy)
            .await
            .unwrap(),
        edit_op
    );
    assert_eq!(
        operator
            .qualify(file.path(), &f.vault, &policy)
            .await
            .unwrap(),
        edit_op
    );
    assert_eq!(
        catalog_query(&f, "?operation=edit").await["data"][0]["price_micro_usd_per_image"],
        EDIT_SALE.to_string()
    );
    operator.withdraw(edit_op).await.unwrap();
    assert_eq!(
        catalog_query(&f, "?operation=edit").await["data"],
        json!([])
    );
    assert_eq!(catalog(&f).await["data"].as_array().unwrap().len(), 1);
    operator.record_cost(edit_op, 0).await.unwrap();

    s.qualifying.store(false, SeqCst);
    let success = submit(&f, &f.bearer, "charge-once", GPT, PROMPT)
        .send()
        .await
        .unwrap();
    assert_eq!(success.status(), 200);
    let rid = request_id(&success);
    let amounts = || {
        sqlx::query_as::<_, (String, String)>(
        "SELECT accounted_micro_usd::text,outstanding_micro_usd::text FROM relay_hosted.text_purchase_periods WHERE source_id=$1",
    ).bind(source).fetch_one(&f.admin)
    };
    assert_eq!(
        amounts().await.unwrap(),
        ("1000".into(), PURCHASE_BOUND.to_string())
    );
    owner_session(&f.admin).await;
    check_image_economics(&f, source, false).await;
    operator.record_cost(rid, PURCHASE_BOUND + 1).await.unwrap();
    check_image_economics(&f, source, true).await;
    assert_eq!(
        amounts().await.unwrap(),
        ((1001 + PURCHASE_BOUND).to_string(), "0".into())
    );
    assert_eq!(
        catalog(&f).await["data"],
        json!([]),
        "an over-limit confirmed cost fences the offer"
    );
    assert_eq!(wallet(&f).await, (CREDIT - SALE, 0));

    let newest = publish_image(&f, source, &supplier, GPT, 300).await;
    assert_eq!(catalog(&f).await["data"].as_array().unwrap().len(), 1);
    operator.withdraw(newest).await.unwrap();
    operator.withdraw(newest).await.unwrap();
    assert_eq!(
        catalog(&f).await["data"],
        json!([]),
        "withdrawal cannot revert to an older offer"
    );
    assert_eq!(s.sends.load(SeqCst), 3);
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL binaries"]
async fn image_presets_require_exact_qualification_and_price_generation_and_edits_separately() {
    use zenith_relay_hosted::qualification::images::Operator;

    let f = Fixture::new().await;
    let s = Arc::new(Supplier::default());
    s.square_side.store(2048, SeqCst);
    let supplier = Listener::start(
        Router::new()
            .route("/v1/images/generations", post(image))
            .route("/v1/images/edits", post(image))
            .with_state(s.clone()),
    )
    .await;
    let source = Uuid::new_v4();
    f.vault
        .put(source, Purpose::Provider, 0, b"fixture-images")
        .await
        .unwrap();
    limit(&f.admin, source, Some(8 * PURCHASE_BOUND)).await;
    publish_image(&f, source, &supplier, GPT, 300).await;
    let send = |op: &str, preset: &str| {
        f.http
            .post(format!("{}/v1/images/generations", f.server.url))
            .bearer_auth(&f.bearer)
            .header("Idempotency-Key", op)
            .json(&json!({"model":GPT,"prompt":PROMPT,"preset":preset}))
    };
    let listing = "?preset=square_2k";
    assert_eq!(catalog_query(&f, listing).await["data"], json!([]));
    assert_eq!(
        send("not-offered", "square_2k")
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    for query in ["?preset=4k", "?preset=square&preset=portrait", "?unknown=x"] {
        let response = f
            .http
            .get(format!("{}/v1/images/models{query}", f.server.url))
            .bearer_auth(&f.bearer)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 400, "{query}");
    }
    assert_eq!(s.sends.load(SeqCst), 0);
    assert_eq!(wallet(&f).await, (CREDIT, 0));

    let operator_pool = db::connect(&fixture_config(), &f._cluster.dsn("route_image_operator"))
        .await
        .unwrap();
    let operator = Operator::open(&operator_pool, &f.origin).await.unwrap();
    let path = tempfile::NamedTempFile::new().unwrap();
    let policy = OutboundPolicy::default();
    let generate_sale = SALE + 10_000;
    let failed_probe = Uuid::new_v4();
    let mut profile = json!({
        "operation":failed_probe,"scope":f.scope,"source":source,"model":GPT,"preset":"square_2k",
        "endpoint":format!("{}/v1",supplier.url),"provider_revision":1,"proxy_revision":0,"uses_proxy":false,
        "price_micro_usd":generate_sale,"purchase_bound_micro_usd":PURCHASE_BOUND,"valid_for_s":300,
    });
    let qualify = || operator.qualify(path.path(), &f.vault, &policy);
    fs::write(path.path(), profile.to_string()).unwrap();
    s.qualifying.store(true, SeqCst);
    s.reply.store(4, SeqCst);
    assert!(
        qualify().await.is_err(),
        "a smaller response must not qualify 2K"
    );
    assert!(
        qualify().await.is_err(),
        "the rejected probe cannot send twice"
    );
    assert_eq!(s.sends.load(SeqCst), 1);
    assert_eq!(catalog_query(&f, listing).await["data"], json!([]));

    s.reply.store(0, SeqCst);
    let generation = Uuid::new_v4();
    profile["operation"] = json!(generation);
    fs::write(path.path(), profile.to_string()).unwrap();
    assert!(
        qualify().await.is_err(),
        "a different operation cannot reuse the source during the failed probe's lease"
    );
    assert_eq!(s.sends.load(SeqCst), 1);
    // Advance the fixture past the claim deadline without waiting for the lease.
    sqlx::query(
        "UPDATE relay_hosted.text_check_attempts SET expires_at=clock_timestamp() WHERE id=$1",
    )
    .bind(failed_probe)
    .execute(&f.admin)
    .await
    .unwrap();
    assert_eq!(qualify().await.unwrap(), generation);
    let models = catalog_query(&f, listing).await;
    assert_eq!(models["data"].as_array().unwrap().len(), 1);
    let offer = &models["data"][0];
    assert_eq!(offer["preset"], "square_2k");
    assert_eq!(
        (offer["width"].as_u64(), offer["height"].as_u64()),
        (Some(2048), Some(2048))
    );
    assert_eq!(
        offer["price_micro_usd_per_image"],
        generate_sale.to_string()
    );
    let square = catalog(&f).await;
    assert_eq!(square["data"][0]["preset"], "square");
    assert_eq!(
        square["data"][0]["price_micro_usd_per_image"],
        SALE.to_string()
    );
    assert!(square["data"][0].get("width").is_none());

    let edits = "?operation=edit&preset=square_2k";
    assert_eq!(catalog_query(&f, edits).await["data"], json!([]));
    let edit = Uuid::new_v4();
    profile["operation"] = json!(edit);
    profile["action"] = json!("edit");
    profile["price_micro_usd"] = json!(EDIT_SALE);
    fs::write(path.path(), profile.to_string()).unwrap();
    assert_eq!(qualify().await.unwrap(), edit);
    assert_eq!(
        catalog_query(&f, edits).await["data"][0]["price_micro_usd_per_image"],
        EDIT_SALE.to_string()
    );
    assert_eq!(
        catalog_query(&f, "?operation=edit").await["data"],
        json!([])
    );

    s.qualifying.store(false, SeqCst);
    let response = send("generate-2k", "square_2k").send().await.unwrap();
    assert_eq!(response.status(), 200);
    let rid = request_id(&response);
    let image: Value = response.json().await.unwrap();
    assert_eq!(image["data"][0]["width"], 2048);
    assert_eq!(image["data"][0]["height"], 2048);
    let original = STANDARD
        .decode(image["data"][0]["b64_json"].as_str().unwrap())
        .unwrap();
    let repeat = send("generate-2k", "square_2k").send().await.unwrap();
    assert_eq!(repeat.status(), 409);
    assert_eq!(request_id(&repeat), rid);
    let conflict = send("generate-2k", "square").send().await.unwrap();
    assert_eq!(conflict.status(), 409);
    assert_eq!(
        conflict.json::<Value>().await.unwrap()["error"]["code"],
        "relay_idempotency_conflict"
    );
    let edited = edit_form_with_preset(
        &f,
        "edit-2k",
        GPT,
        &[("image", &original)],
        "preset-test",
        Some("square_2k"),
    )
    .send()
    .await
    .unwrap();
    assert_eq!(edited.status(), 200, "2K output fits the edit input bounds");
    let receipt: Value = status(&f, &f.bearer, request_id(&edited))
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(receipt["data"]["charge_micro_usd"], EDIT_SALE.to_string());
    let receipt: Value = status(&f, &f.bearer, rid).await.json().await.unwrap();
    assert_eq!(
        receipt["data"]["charge_micro_usd"],
        generate_sale.to_string()
    );
    assert_eq!(wallet(&f).await, (CREDIT - generate_sale - EDIT_SALE, 0));

    s.reply.store(4, SeqCst);
    let changed_size = send("changed-size", "square_2k").send().await.unwrap();
    assert_eq!(changed_size.status(), 503);
    let receipt: Value = status(&f, &f.bearer, request_id(&changed_size))
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(receipt["data"]["charge_micro_usd"], Value::Null);
    assert_eq!(
        s.sends.load(SeqCst),
        6,
        "no repeat, fallback or retry reached the supplier"
    );
}
