use super::*;
use fixture_files::{FixturePath, executable};
use std::process::Command;

#[tokio::test]
#[ignore = "requires RELAY_TEST_CADDY and disposable PostgreSQL via RELAY_TEST_PG_BIN"]
async fn edge_installer_routes_a_server_domain_to_the_standalone_worker() {
    const HOST: &str = "relay.example";
    let port = caddy::reserve();
    let origin = format!("https://{HOST}:{}", port.local_addr().unwrap().port());
    let (f, reader) = operating(&origin).await;
    let (_worker, base) = worker(&f).await;
    let edge = installer_edge(port, HOST, &base).await;
    assert_eq!(edge.origin, f.origin);
    let private = edge.get("/metrics").send().await.unwrap();
    assert_eq!(private.status(), 404);
    check_domain(&f, &reader, &edge.http2, &edge.origin).await;
    check_selection(&f, &base, 2, 0).await;
}

#[tokio::test]
#[ignore = "requires RELAY_TEST_CADDY and disposable PostgreSQL via RELAY_TEST_PG_BIN"]
async fn localhost_https_uses_free_api_capacity_and_keeps_receipts_after_restart() {
    let port = caddy::reserve();
    let (f, _reader) = operating(&caddy::origin(&port)).await;
    let (first_worker, a) = worker(&f).await;
    let (second_worker, b) = worker(&f).await;
    let edge = installer_edge(port, "localhost", &a).await;
    let gate = Arc::new(ReplyGate::default());
    *f.b.provider.reply_gate.lock().unwrap() = Some(gate.clone());
    let first =
        tokio::spawn(post_model(&edge.http2, &edge.origin, &f, MODEL, "first", 1000).send());
    tokio::time::timeout(Duration::from_secs(5), gate.entered.notified())
        .await
        .expect("the cheapest API must receive the first request");
    let submit = |url: &str, op: &str| post_model(&f.http, url, &f, MODEL, op, 1000).send();
    let second = submit(&b, "second").await.unwrap();
    f.verify_purchase(second, f.a.item, 3500, 2300, "2300")
        .await;
    payment::assert_wallet_with_holds(&f.admin, f.space, CREDIT - 7000, 3500, 4).await;
    gate.release.notify_one();
    let response = first.await.unwrap().unwrap();
    let id = request_id(&response);
    f.verify_purchase(response, f.b.item, 3500, 1600, "1600")
        .await;
    drop((edge, first_worker, second_worker));
    let (_restarted, next) = worker(&f).await;
    replay(submit(&next, "first").await.unwrap(), id).await;
    assert_eq!(f.sends(), (1, 1));
    let third = submit(&next, "third").await.unwrap();
    f.verify_purchase(third, f.b.item, 3500, 1600, "1600").await;
    assert_eq!(f.sends(), (1, 2));
    payment::assert_wallet(&f.admin, f.space, CREDIT - 10500, 7).await;
}

async fn installer_edge(port: std::net::TcpListener, host: &str, base: &str) -> caddy::Edge {
    let origin = format!("https://{host}:{}", port.local_addr().unwrap().port());
    let backend = base.strip_prefix("http://127.0.0.1:").unwrap();
    let root = fixture_files::private_root();
    // Use the installer's public path allowlist and the exact text proxy
    // template, without invoking the deployment script or a system service.
    let deploy = bundle()
        .map(|dir| dir.join("deploy"))
        .filter(|path| path.join("installer").is_dir())
        .unwrap_or_else(|| std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../deploy"));
    let config = fs::read_to_string(deploy.join("installer/Caddyfile"))
        .unwrap()
        .replace("\r\n", "\n")
        .replacen("{\n", "{\n\tauto_https disable_redirects\n", 1)
        .replace("\n\troute {", "\n\ttls internal\n\troute {")
        .replace(
            "unix//run/relay-hosted-setup/owner.sock",
            &format!("127.0.0.1:{}", support::port()),
        );
    fs::write(root.path().join("Caddyfile"), config).unwrap();
    let text_proxy = fs::read_to_string(deploy.join("rolling/rollout.sh"))
        .unwrap()
        .replace("\r\n", "\n")
        .split_once("text_proxy=$(cat <<EOF\n")
        .and_then(|(_, script)| script.split_once("\nEOF"))
        .expect("active Hosted text proxy template")
        .0
        .replace("$text_port", backend);
    fs::write(
        root.path().join("active.caddy"),
        format!(
            "(relay-private-probes) {{\n\trespond 404\n}}\n\
             (relay-control) {{\n}}\n(relay-intake) {{\n}}\n(relay-copy) {{\n}}\n\
             (relay-route-marker) {{\n}}\n\
             (relay-inference) {{\n{text_proxy}\n}}\n"
        ),
    )
    .unwrap();
    let mut cmd = Command::new(executable(FixturePath::Caddy));
    cmd.current_dir(root.path())
        .args(["run", "--adapter", "caddyfile", "--config", "Caddyfile"])
        .env("RELAY_HOSTED_SITE", &origin)
        .env("RELAY_HOSTED_BIND", "bind 127.0.0.1")
        .env("RELAY_HOSTED_EDGE_STORAGE", root.path().join("edge state"))
        .env("RELAY_HOSTED_EDGE_ADMIN", "off")
        .env("RELAY_HOSTED_PROBE_PORT", support::port().to_string())
        .env("RELAY_HOSTED_EDGE_ROUTE", "active.caddy")
        .env("XDG_CONFIG_HOME", root.path());
    caddy::Edge::launch(port, host, root, cmd).await
}
