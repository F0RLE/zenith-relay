use super::*;
use sqlx::PgPool;

async fn available_methods(app: &App) -> Value {
    let response = methods(State(app.clone())).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), 4096)
        .await
        .unwrap();
    serde_json::from_slice::<Value>(&body).unwrap()["data"]["methods"].take()
}

async fn verified_callback(app: &App, method: Method) -> HeaderMap {
    let federation = &app.auth.as_ref().unwrap().federation;
    let provider = federation.provider(method).unwrap();
    let login = login_context(app, provider).await.unwrap().unwrap();
    let (start, state) = federation.start_attempt(&HeaderMap::new()).ok().unwrap();
    assert!(start.issue(
        Instant::now,
        state.clone(),
        Nonce::new("fixture".into()),
        oidc::PkceCodeVerifier::new("fixture".into()),
        Flow {
            method,
            intent: Intent::SignIn(login, "/admin/overview".into()),
        },
        false,
    ));
    let (pending, _permit) = federation
        .attempts
        .claim(&start.cookie, &state, true, Instant::now)
        .ok()
        .unwrap();
    let ticket = browser::random().unwrap();
    federation.verified.lock().unwrap().insert(
        *ticket,
        Verified {
            flow: pending.context,
            subject: provider.subject_tag("fixture"),
            fence: pending.fence,
        },
    );
    HeaderMap::from_iter([
        (header::ORIGIN, app.origin.parse().unwrap()),
        (
            header::COOKIE,
            format!("{FINISH}={}", hex::encode(ticket.as_ref()))
                .parse()
                .unwrap(),
        ),
    ])
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL via RELAY_TEST_PG_BIN"]
async fn upgrade_revokes_identity_only_sessions_and_login_needs_an_enrolled_factor_and_key() {
    let cluster = cluster::Cluster::new();
    let boot = PgPool::connect(&cluster.dsn("fixture_boot")).await.unwrap();
    let config = Config::parse(include_str!("../../../../config.example.toml")).unwrap();
    let origin = &config.server.public_origin;
    let mut migrations = sqlx::migrate!("./migrations");
    migrations.create_schema("relay_hosted");
    migrations.dangerous_set_table_name("relay_hosted._sqlx_migrations");
    let mut conn = boot.acquire().await.unwrap();
    sqlx::query("SELECT set_config('relay_hosted.initial_public_origin',$1,false)")
        .bind(origin)
        .execute(&mut *conn)
        .await
        .unwrap();
    migrations.run_to(1, &mut *conn).await.unwrap();
    drop(conn);

    let owner: Uuid = sqlx::query_scalar(
        "WITH owner AS (INSERT INTO relay_hosted.users(id) VALUES(gen_random_uuid()) RETURNING id)
         INSERT INTO relay_hosted.admin_assignments(user_id,role) SELECT id,'owner' FROM owner
         RETURNING user_id",
    )
    .fetch_one(&boot)
    .await
    .unwrap();
    sqlx::query("UPDATE relay_hosted.installations SET setup_state='claimed', owner_user_id=$1")
        .bind(owner)
        .execute(&boot)
        .await
        .unwrap();
    let (auth, _listener, _issuer) = fixture_providers(&config, origin).await;
    for (n, provider) in (1_u8..).zip(&auth.federation.providers) {
        let link: Uuid = sqlx::query_scalar(
            "INSERT INTO relay_hosted.owner_identity_links(owner_id,provider,binding,subject_tag)
             VALUES($1,$2,$3,$4) RETURNING id",
        )
        .bind(owner)
        .bind(provider.method.name())
        .bind(provider.binding.as_slice())
        .bind(provider.subject_tag("fixture").as_slice())
        .fetch_one(&boot)
        .await
        .unwrap();
        sqlx::query(
            "SELECT relay_hosted.insert_owner_browser_session(user_id,NULL,$1,installation_epoch,user_epoch,$2,clock_timestamp())
             FROM relay_hosted.active_owner_authority",
        )
        .bind(link)
        .bind([n; 32].as_slice())
        .execute(&boot)
        .await
        .unwrap();
    }
    let credential = [41_u8];
    let passkey_session = [42_u8; 32];
    sqlx::query("INSERT INTO relay_hosted.admin_credentials(credential_id,user_id,passkey) VALUES($1,$2,'{}')")
        .bind(credential.as_slice())
        .bind(owner)
        .execute(&boot)
        .await
        .unwrap();
    sqlx::query(
        "SELECT relay_hosted.insert_owner_session(user_id,$1,installation_epoch,user_epoch,$2,clock_timestamp())
         FROM relay_hosted.active_owner_authority",
    )
    .bind(credential.as_slice())
    .bind(passkey_session.as_slice())
    .execute(&boot)
    .await
    .unwrap();

    db::migrate(&boot, origin).await.unwrap();
    let sessions: Vec<Vec<u8>> =
        sqlx::query_scalar("SELECT verifier FROM relay_hosted.admin_sessions")
            .fetch_all(&boot)
            .await
            .unwrap();
    assert_eq!(sessions, [passkey_session.to_vec()]);

    let mut app = Arc::new(http::StateData {
        pool: boot.clone(),
        origin: origin.clone(),
        display_name: "Relay".into(),
        logo: None,
        landing_activity: false,
        policies: Default::default(),
        public_pricing: Default::default(),
        capture: None,
        auth: Some(auth),
        customer: None,
    });
    assert_eq!(available_methods(&app).await, json!([]));
    let totp = fixture_factor(&boot, app.auth.as_ref().unwrap(), origin, owner).await;
    assert_eq!(available_methods(&app).await, json!(["google", "telegram"]));

    let google = verified_callback(&app, Method::Google).await;
    let telegram = verified_callback(&app, Method::Telegram).await;
    let challenge = finish(State(app.clone()), google).await;
    assert_eq!(challenge.status(), StatusCode::OK);
    let cookies: Vec<&str> = challenge
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .map(|value| value.to_str().unwrap().split_once(';').unwrap().0)
        .collect();
    let has_name = |line: &str, name| line.split_once('=').is_some_and(|(key, _)| key == name);
    assert!(!cookies.iter().any(|line| has_name(line, SESSION)));
    let attempt = cookies
        .into_iter()
        .find(|line| has_name(line, ATTEMPT))
        .unwrap();

    // Both pending phases must fail if the factor disappears, even without a revision bump.
    sqlx::query("DELETE FROM relay_hosted.owner_totp_factors WHERE owner_id=$1")
        .bind(owner)
        .execute(&boot)
        .await
        .unwrap();
    assert_eq!(available_methods(&app).await, json!([]));
    assert_eq!(
        finish(State(app.clone()), telegram).await.status(),
        StatusCode::UNAUTHORIZED
    );
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let request = Request::builder()
        .header(header::ORIGIN, origin)
        .header(header::COOKIE, attempt)
        .header(header::CONTENT_TYPE, "application/json")
        .body(axum::body::Body::from(
            json!({"code":totp.generate(seconds).to_string()}).to_string(),
        ))
        .unwrap();
    assert_eq!(
        signin::second_factor(State(app.clone()), request)
            .await
            .status(),
        StatusCode::CONFLICT
    );

    fixture_factor(&boot, app.auth.as_ref().unwrap(), origin, owner).await;
    let in_flight = verified_callback(&app, Method::Google).await;
    Arc::get_mut(&mut app).unwrap().auth.as_mut().unwrap().totp = None;
    assert_eq!(available_methods(&app).await, json!([]));
    assert_eq!(
        finish(State(app.clone()), in_flight).await.status(),
        StatusCode::UNAUTHORIZED
    );
    let headers = HeaderMap::from_iter([(header::ORIGIN, origin.parse().unwrap())]);
    for provider in ["google", "telegram"] {
        let response = begin(
            State(app.clone()),
            Path(provider.into()),
            RawQuery(None),
            headers.clone(),
        )
        .await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        assert!(!response.headers().contains_key(header::SET_COOKIE));
    }
    let provider_sessions: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM relay_hosted.admin_sessions WHERE identity_link_id IS NOT NULL",
    )
    .fetch_one(&boot)
    .await
    .unwrap();
    assert_eq!(provider_sessions, 0);
}
