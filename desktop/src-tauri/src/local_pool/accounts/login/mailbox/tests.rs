use super::{mailbox_url, message::parse, public_address};

const EMAIL: &str = "person+inbox@example.test";

#[test]
fn pasted_link_selects_its_own_service_and_mailbox() {
    for link in [
        "https://mail.example.test/new?to=person%2Binbox%40example.test&view=code",
        "https://inbox.example.test/mail/person+inbox@example.test/latest",
        "https://api.icmail.pro/api/free/v4/getcode?id=person%2Binbox%40example.test",
    ] {
        assert_eq!(mailbox_url(EMAIL, link).unwrap().as_str(), link);
    }
    let url = mailbox_url(
        EMAIL,
        "https://mail.example.test/get?lang=ru&to=person+inbox@example.test&view=a+b&v=x%3Dy",
    )
    .unwrap();
    assert_eq!(
        url.query(),
        Some("lang=ru&to=person%2Binbox@example.test&view=a+b&v=x%3Dy")
    );
}

#[test]
fn incompatible_links_are_rejected_before_io() {
    for link in [
        "https://mail.example.test/inbox",
        "https://mail.example.test/?id=other@example.test",
        "https://mail.example.test/?id=other@example.test&to=person+inbox@example.test",
        "https://mail.example.test/person+inbox@example.test?to=person%2Binbox%40example.test",
        "https://mail.example.test/#person+inbox@example.test",
        "https:///mail.example.test/person+inbox@example.test",
        "https://@mail.example.test/person+inbox@example.test",
        "https://box.local/person+inbox@example.test",
        "https://mail..test/person+inbox@example.test",
        "http://mail.example.test/?to=person+inbox@example.test",
        "https://localhost/?id=person+inbox@example.test",
        "https://127.0.0.1/?id=person+inbox@example.test",
        "https://[::1]/?id=person+inbox@example.test",
        "https://mail.example.test:8080/?to=person+inbox@example.test",
        "https://user:pw@mail.example.test/?id=person+inbox@example.test",
    ] {
        assert!(mailbox_url(EMAIL, link).is_none());
    }
}

#[test]
fn only_public_resolution_is_eligible() {
    for addr in [
        "127.0.0.1",
        "192.168.1.2",
        "100.64.0.2",
        "169.254.169.254",
        "10.0.0.1",
        "172.16.1.1",
        "0.0.0.0",
        "::1",
        "fe80::1",
        "::ffff:127.0.0.1",
        "fc00::1",
        "64:ff9b::a00:1",
    ] {
        assert!(!public_address(addr.parse().unwrap()));
    }
    for addr in ["1.1.1.1", "2606:4700:4700::1111"] {
        assert!(public_address(addr.parse().unwrap()));
    }
}

#[test]
fn api_plain_text_and_static_html_can_change_between_requests() {
    for body in [
        r#"{"ok":true,"code":"012345","cursor":987654,"recipient":"person+inbox@example.test"}"#,
        r#"{"data":[{"verification_code":"012345","id":"654321"}]}"#,
        r#"{"payload":{"renamed":"Your verification code: 012345","ids":["654321"]}}"#,
        r#"{"payload":{"html":"<p>Код входа: <b>012345</b></p>"}}"#,
        r#"{"otp":"012345","subject":"Your code is 012345"}"#,
        r#"{"code":"Code: 012345","to":[{"address":"person+inbox@example.test"}]}"#,
        " 012345\n",
        "Код подтверждения: 012345.",
        "您的验证码是012345，请勿分享。",
        "012345 is your login code.",
        "<body><script>012346</script><style>.code{color:#123456}</style><p hidden>778899</p><div data-id='112233'>012345</div>",
        "<main><h2>Code:</h2><strong>012&#51;45</strong></main>",
    ] {
        assert_eq!(parse(body, EMAIL).as_deref(), Some("012345"));
    }
    assert_eq!(
        parse(r#"{"data":{"otp":123456}}"#, EMAIL).as_deref(),
        Some("123456")
    );
}

#[test]
fn no_guessing_from_metadata_errors_scripts_or_multiple_messages() {
    for body in [
        r#"{"id":"789012","status":200,"cursor":123456}"#,
        r#"{"ok":false,"code":"123456"}"#,
        r#"{"recipient":"other@example.test","code":"123456"}"#,
        r#"{"to":[{"address":"other@example.test"}],"code":"123456"}"#,
        r#"{"ids":["123456"],"tracking":"789012"}"#,
        r#"{"error":"Your code: 123456"}"#,
        r#"{"code":"123456","body":"Another code: 789012"}"#,
        r#"[{"otp":"123456"},{"otp":"654321"}]"#,
        r#"{"code":"123456""#,
        "<script>Code: 012345</script><a href='/012345'>Inbox</a>",
        "<p>Code: 123456</p><p>Code: 654321</p>",
        "Order number: 123456",
        "Code: 0123456789",
        "Code: not123456",
    ] {
        assert_eq!(parse(body, EMAIL), None);
    }
}
