use super::read_limited;
use std::fs;

#[test]
fn server_account_supply_is_opt_in_for_an_https_domain_with_owner_passkeys() {
    let example = include_str!("../../config.example.toml");
    let parse = super::Config::parse;
    assert!(parse(example).unwrap().server.account_supply_port.is_none());
    let enabled = example
        .replace("\r\n", "\n")
        .replace("# account_supply_port =", "account_supply_port =");
    let site = enabled
        .replace("http://localhost:1443", "https://relay.example")
        .replace(
            "admin_rp_id = \"localhost\"",
            "admin_rp_id = \"relay.example\"",
        );
    assert_eq!(
        parse(&site).unwrap().server.account_supply_port,
        Some(14749)
    );
    for invalid in [
        enabled.replace("http://localhost", "https://localhost"),
        site.replace("https://", "http://"),
        site.replace("relay.example", "relay.localhost"),
        site.replace("14749", "443"),
        site.replace("14749", "1443"),
        site.replace("[auth]\nadmin_rp_id = \"relay.example\"", ""),
    ] {
        assert!(parse(&invalid).is_err());
    }
}

#[test]
fn websocket_limits_are_opt_in_and_bounded() {
    let example = include_str!("../../config.example.toml");
    let config = super::Config::parse(example).unwrap();
    assert!(!config.server.text_websocket_qualification);
    let limits = config.server.text_websocket_limits;
    assert_eq!((limits.per_worker, limits.per_workspace), (2048, 2048));

    for (field, expected) in [
        ("per_worker = 32", (32, 32)),
        ("per_workspace = 8", (2048, 8)),
    ] {
        let input = example.replace(
            "[server]",
            &format!("[server]\ntext_websocket_limits = {{ {field} }}"),
        );
        let limits = super::Config::parse(&input)
            .unwrap()
            .server
            .text_websocket_limits;
        assert_eq!((limits.per_worker, limits.per_workspace), expected);
    }

    for (worker, workspace) in [
        (1000, 100),
        (1, 1),
        (2048, 2048),
        (0, 1),
        (10, 0),
        (10, 11),
        (2049, 1),
    ] {
        let input = example.replace(
            "[server]",
            &format!("[server]\ntext_websocket_limits = {{ per_worker = {worker}, per_workspace = {workspace} }}"),
        );
        let got = super::Config::parse(&input);
        if (1..=2048).contains(&worker) && (1..=worker).contains(&workspace) {
            let got = got.unwrap().server.text_websocket_limits;
            assert_eq!((got.per_worker, got.per_workspace), (worker, workspace));
        } else {
            assert_eq!(got.err(), Some("invalid text WebSocket limits"));
        }
    }
}

#[test]
fn parser_limit_applies_to_direct_callers() {
    let text = " ".repeat(65_536);
    assert!(super::checked_text(&text).is_ok());
    assert_eq!(
        super::checked_text(&(text + " ")),
        Err("configuration exceeds 64 KiB")
    );
    assert!(super::Config::parse(&" ".repeat(65_537)).is_err());
}

#[test]
fn explicit_regular_files_are_bounded() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("config.toml");
    fs::write(&path, "test").unwrap();
    assert_eq!(
        read_limited(&path, 4, false).as_deref().map(|s| s.as_str()),
        Some("test")
    );
    assert!(read_limited(&path, 3, false).is_none());
    assert!(read_limited(root.path(), 100, false).is_none());
    assert!(read_limited(std::path::Path::new("relative.toml"), 100, false).is_none());
    assert!(read_limited(&root.path().join("nested/../config.toml"), 100, false).is_none());

    fs::write(&path, [0xff]).unwrap();
    assert!(read_limited(&path, 4, false).is_none());
}

#[cfg(unix)]
#[test]
fn credentials_reject_links_and_public_permissions() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("credential");
    fs::write(&path, "synthetic").unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    assert!(read_limited(&path, 100, true).is_some());
    let link = root.path().join("alias");
    symlink(&path, &link).unwrap();
    assert!(read_limited(&link, 100, false).is_none());
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(read_limited(&path, 100, true).is_none());
}
