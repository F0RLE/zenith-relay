mod support;

use fixture_files::{FixturePath, executable, operator_path};
use reqwest::{Certificate, Client, StatusCode};
use sqlx::PgPool;
use std::{fs, net::TcpListener, path::Path, process::Command, time::Duration};
use support::{Cluster, Process, fixture_files, port, ready};
use zenith_relay_hosted::{config::Config, db, setup};

fn config(origin: &str, port: u16) -> String {
    include_str!("../config.example.toml")
        .replace("http://localhost:1443", origin)
        .replace("127.0.0.1:1443", &format!("127.0.0.1:{port}"))
}

#[tokio::test]
#[ignore = "requires private PostgreSQL, Caddy, the production web build and Chromium"]
async fn install_owner_enters_admin_without_a_second_sign_in() {
    let cluster = Cluster::new();
    let root = cluster.temp.path();
    let web = Path::new(env!("CARGO_MANIFEST_DIR")).join("../web");
    let dist = operator_path(FixturePath::WebDist).expect("set RELAY_HOSTED_TEST_WEB");
    let caddy = executable(FixturePath::Caddy);
    assert!(dist.join("index.html").is_file());
    let boot = PgPool::connect(&cluster.dsn("fixture_boot")).await.unwrap();
    cluster
        .create_logins(
            &boot,
            &["fixture_migrator", "fixture_setup", "fixture_runtime"],
        )
        .await;
    sqlx::query("GRANT CREATE ON DATABASE postgres TO fixture_migrator")
        .execute(&boot)
        .await
        .unwrap();

    let reserved = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let addr = reserved.local_addr().unwrap();
    let origin = format!("https://localhost:{}", addr.port());
    let web_port = port();
    let settings = config(&origin, web_port);
    let config_path = root.join("runtime.toml");
    fs::write(&config_path, &settings).unwrap();
    let c = Config::parse(&settings).unwrap();
    let migrator = db::connect(&c, &cluster.dsn("fixture_migrator"))
        .await
        .unwrap();
    db::migrate(&migrator, &origin).await.unwrap();
    db::enable_runtime_workspace(&migrator, &origin)
        .await
        .unwrap();
    sqlx::raw_sql(
        "GRANT USAGE ON SCHEMA relay_hosted TO fixture_runtime;
         GRANT SELECT ON relay_hosted.closed_installation, relay_hosted._sqlx_migrations TO fixture_runtime;",
    )
    .execute(&migrator)
    .await
    .unwrap();
    for (sql, name, role) in [
        (
            include_str!("../runtime-grants.sql"),
            "runtime_role",
            "fixture_runtime",
        ),
        (
            include_str!("../setup-grants.sql"),
            "setup_role",
            "fixture_setup",
        ),
    ] {
        sqlx::raw_sql(sqlx::AssertSqlSafe(
            sql.replace(&format!(":\"{name}\""), role),
        ))
        .execute(&migrator)
        .await
        .unwrap();
    }
    let separated: bool = sqlx::query_scalar(
        "SELECT NOT has_function_privilege('fixture_runtime',
             'relay_hosted.bind_first_owner_for_install(uuid,bigint,text,uuid,bytea,jsonb,bigint,bytea)','EXECUTE')
            AND NOT has_function_privilege('fixture_setup',
             'relay_hosted.complete_first_owner_login(text,bytea,bytea)','EXECUTE')
            AND NOT has_table_privilege('fixture_runtime','relay_hosted.first_owner_login','SELECT')
            AND NOT has_table_privilege('fixture_setup','relay_hosted.first_owner_login','INSERT')",
    )
    .fetch_one(&boot)
    .await
    .unwrap();
    assert!(separated);

    let browser_key = cluster.role_file("browser-key");
    fs::write(&browser_key, [12; 32]).unwrap();
    let routes = root.join("active.caddy");
    fs::write(
        &routes,
        format!(
            "# relay-rollout-v1 blue fixture -\n\
             (relay-intake) {{\n\treverse_proxy @intake 127.0.0.1:{}\n}}\n\
             (relay-copy) {{\n}}\n\
             (relay-inference) {{\n}}\n\
             (relay-route-marker) {{\n\
             \theader /api/hosted/v1/public/config X-Relay-Installation fixture-installation\n}}\n\
             (relay-private-probes) {{\n\trespond 404\n}}\n\
             (relay-control) {{\n\treverse_proxy @control 127.0.0.1:{web_port}\n}}\n",
            port(),
        ),
    )
    .unwrap();
    let mut normal = Process(
        cluster
            .cli("fixture_runtime", &config_path)
            .env("ZENITH_RELAY_HOSTED_BROWSER_KEY_FILE", &browser_key)
            .env("ZENITH_RELAY_HOSTED_ROUTES_DIR", root)
            .env("ZENITH_RELAY_HOSTED_SLOT", "blue")
            .args([
                "serve-slot",
                "--bind",
                &format!("127.0.0.1:{web_port}"),
                "--web-dist",
            ])
            .arg(&dist)
            .spawn()
            .unwrap(),
    );
    let local = Client::builder().no_proxy().build().unwrap();
    ready(
        &mut normal,
        &local,
        &format!("http://127.0.0.1:{web_port}/health/ready"),
    )
    .await;

    let codes = root.join("codes");
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new().mode(0o700).create(&codes).unwrap();
    }
    #[cfg(not(unix))]
    fs::create_dir(&codes).unwrap();
    #[cfg(not(unix))]
    let setup_port = port();
    #[cfg(unix)]
    let upstream = format!("unix/{}", root.join("setup.sock").display());
    #[cfg(not(unix))]
    let upstream = format!("127.0.0.1:{setup_port}");
    // Same edge rules as the installer; local TLS and fixture addresses only.
    let edge_config = root.join("Caddyfile");
    fs::write(
        &edge_config,
        include_str!("../../deploy/installer/Caddyfile")
            .replace("\r\n", "\n")
            .replacen("{\n", "{\n\tauto_https disable_redirects\n", 1)
            .replace("\n\troute {", "\n\ttls internal\n\troute {")
            .replace("unix//run/relay-hosted-setup/owner.sock", &upstream),
    )
    .unwrap();
    let edge_storage = root.join("tls");
    let ca_path = edge_storage.join("pki/authorities/local/root.crt");
    let cert_path = root.join("edge-cert.pem");
    drop(reserved);
    let mut edge = Process(
        Command::new(caddy)
            .current_dir(root)
            .args(["run", "--adapter", "caddyfile", "--config"])
            .arg(&edge_config)
            .env("RELAY_HOSTED_SITE", &origin)
            .env("RELAY_HOSTED_BIND", "bind 127.0.0.1")
            .env("RELAY_HOSTED_EDGE_STORAGE", &edge_storage)
            .env("RELAY_HOSTED_EDGE_ID", "fixture-installation")
            .env("RELAY_HOSTED_EDGE_ADMIN", "off")
            .env("RELAY_HOSTED_PROBE_PORT", port().to_string())
            .env(
                "RELAY_HOSTED_EDGE_ROUTE",
                routes.to_string_lossy().replace('\\', "/"),
            )
            .env("XDG_CONFIG_HOME", root)
            .spawn()
            .unwrap(),
    );
    let https = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            if let Some(status) = edge.0.try_wait().unwrap() {
                panic!("Caddy exited before the owner fixture was ready ({status})");
            }
            if let Ok(pem) = fs::read(&ca_path)
                && let Ok(cert) = Certificate::from_pem(&pem)
            {
                let http = Client::builder()
                    .resolve("localhost", addr)
                    .no_proxy()
                    .tls_certs_only([cert])
                    .build()
                    .unwrap();
                if let Ok(r) = http
                    .get(format!("{origin}/api/hosted/v1/public/config"))
                    .send()
                    .await
                    && r.status() == StatusCode::OK
                {
                    assert_eq!(r.headers()["X-Relay-Installation"], "fixture-installation");
                    assert_eq!(
                        r.json::<serde_json::Value>().await.unwrap()["data"]["registration_open"],
                        false
                    );
                    break http;
                }
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    })
    .await
    .expect("the owner fixture did not become ready over HTTPS");
    let status_page = https.get(format!("{origin}/status")).send().await.unwrap();
    assert_eq!(status_page.status(), StatusCode::OK);
    let content_type = status_page.headers()["content-type"].to_str().unwrap();
    assert!(content_type.starts_with("text/html"));
    for path in [
        "/setup/owner",
        "/setup/recovery",
        "/v1/models",
        "/health/ready",
    ] {
        assert_eq!(
            https
                .get(format!("{origin}{path}"))
                .send()
                .await
                .unwrap()
                .status(),
            404
        );
    }

    // Pin only the fixture leaf key in Chromium, not an untrusted TLS override.
    let mut stream = std::net::TcpStream::connect(addr).unwrap();
    let mut tls = openssl::ssl::SslConnector::builder(openssl::ssl::SslMethod::tls()).unwrap();
    tls.set_ca_file(&ca_path).unwrap();
    let cert = tls
        .build()
        .connect("localhost", &mut stream)
        .unwrap()
        .ssl()
        .peer_certificate()
        .unwrap();
    fs::write(&cert_path, cert.to_pem().unwrap()).unwrap();

    let setup_db = db::connect(&c, &cluster.dsn("fixture_setup"))
        .await
        .unwrap();
    let setup = tokio::spawn({
        let (dist, codes) = (dist.clone(), codes.clone());
        #[cfg(unix)]
        let socket = root.join("setup.sock");
        async move {
            #[cfg(unix)]
            let result = setup::run_installer(&c, &setup_db, &dist, &codes, &socket).await;
            #[cfg(not(unix))]
            let result = setup::run_local_browser(
                &c,
                &setup_db,
                &dist,
                &codes,
                ([127, 0, 0, 1], setup_port).into(),
            )
            .await;
            result
        }
    });
    ready(&mut edge, &https, &format!("{origin}/setup/owner")).await;
    let code = fixture_files::setup_code(&codes);
    let mut browser = Process(
        Command::new("bun")
            .current_dir(web)
            .args(["tests/integration/installer-owner.mjs", &origin])
            .arg(&code)
            .arg(&cert_path)
            .spawn()
            .unwrap(),
    );
    assert!(support::exited(&mut browser).await.success());
    assert!(setup.await.unwrap().is_ok());
    assert!(!code.exists());
    assert_eq!(
        https
            .get(format!("{origin}/setup/owner"))
            .send()
            .await
            .unwrap()
            .status(),
        404
    );

    let counts: (i64, i64, i64, String) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM relay_hosted.admin_credentials),
         (SELECT count(*) FROM relay_hosted.admin_sessions),
         (SELECT count(*) FROM relay_hosted.first_owner_login), mode
         FROM relay_hosted.service_control",
    )
    .fetch_one(&boot)
    .await
    .unwrap();
    assert_eq!(counts, (1, 1, 0, "qualification".into()));
    drop(normal);
    cluster.stop();
}
