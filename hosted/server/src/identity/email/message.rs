use lettre::{
    Address, Message,
    message::{Mailbox, MultiPart},
};
use serde::{Deserialize, Deserializer, de};
use std::{collections::BTreeMap, sync::LazyLock};

#[derive(Clone, Copy)]
pub(in crate::identity) struct Locale(&'static str, &'static Translation);

#[derive(Clone, Copy)]
pub(super) enum Kind {
    SignIn,
    Link,
    Totp,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Translation {
    sign_in_title: String,
    sign_in_action: String,
    link_title: String,
    link_action: String,
    totp_title: String,
    totp_action: String,
    intro: String,
    expiry: String,
    ignore: String,
}

static CATALOG: LazyLock<BTreeMap<String, Translation>> = LazyLock::new(|| {
    serde_json::from_str(include_str!(concat!(
        env!("OUT_DIR"),
        "/email-translations.json"
    )))
    .expect("valid bundled email translations")
});

impl<'de> Deserialize<'de> for Locale {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let code = String::deserialize(deserializer)?;
        CATALOG
            .get_key_value(&code)
            .map(|(lang, translation)| Self(lang, translation))
            .ok_or_else(|| de::Error::custom("unsupported email locale"))
    }
}

#[cfg_attr(feature = "local-account-workspace", derive(serde::Serialize))]
pub(super) struct SignInMessage {
    subject: String,
    #[cfg(any(feature = "local-account-workspace", test))]
    url: String,
    html: String,
    #[cfg_attr(feature = "local-account-workspace", serde(skip))]
    plain: String,
}

impl SignInMessage {
    pub(super) fn render(
        brand: &str,
        origin: &str,
        state: &str,
        locale: Locale,
        kind: Kind,
    ) -> Self {
        let Locale(lang, copy) = locale;
        let (title, action) = match kind {
            Kind::SignIn => (&copy.sign_in_title, &copy.sign_in_action),
            Kind::Link => (&copy.link_title, &copy.link_action),
            Kind::Totp => (&copy.totp_title, &copy.totp_action),
        };
        let Translation {
            intro,
            expiry,
            ignore,
            ..
        } = copy;
        let subject = format!("{title} · {brand}");
        // Keep the token out of the server URL and access logs. Only the explicit POST consumes it.
        let url = format!("{origin}/login/email#{state}");
        let plain = format!("{subject}\n\n{intro}\n\n{url}\n\n{expiry}\n{ignore}\n");
        let html = format!(
            include_str!("sign-in.html"),
            lang = escape(lang),
            title = escape(title),
            action = escape(action),
            intro = escape(intro),
            expiry = escape(expiry),
            ignore = escape(ignore),
            accent = "#164c3c",
            brand = escape(brand),
            url = escape(&url),
        );
        Self {
            subject,
            #[cfg(any(feature = "local-account-workspace", test))]
            url,
            html,
            plain,
        }
    }

    pub(super) fn into_mail(
        self,
        from: Address,
        to: Address,
        brand: &str,
    ) -> Result<Message, lettre::error::Error> {
        Message::builder()
            .from(Mailbox::new(Some(brand.into()), from))
            .to(Mailbox::new(None, to))
            .subject(self.subject)
            .multipart(MultiPart::alternative_plain_html(self.plain, self.html))
    }
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mail_and_preview_share_the_same_safe_one_time_link() {
        let locale = serde_json::from_value(serde_json::json!("ru")).unwrap();
        let mail = SignInMessage::render(
            "Relay <API>",
            "https://relay.example.test",
            &"01".repeat(32),
            locale,
            Kind::SignIn,
        );
        assert!(
            mail.url
                .starts_with("https://relay.example.test/login/email#")
        );
        assert_eq!(mail.url.split_once('#').unwrap().1.len(), 64);
        assert!(mail.html.contains("Relay &lt;API&gt;"));
        assert!(mail.html.contains(&format!("href=\"{}\"", mail.url)));
        assert_eq!(mail.html.matches(&mail.url).count(), 1);
        assert!(mail.plain.contains(&mail.url));
        let message = mail
            .into_mail(
                "relay@example.test".parse().unwrap(),
                "user@example.test".parse().unwrap(),
                "Relay",
            )
            .unwrap();
        let mime = String::from_utf8(message.formatted()).unwrap();
        assert!(mime.contains("multipart/alternative"));
        assert!(mime.contains("text/plain; charset=utf-8"));
        assert!(mime.contains("text/html; charset=utf-8"));
    }

    #[test]
    fn email_uses_bundled_hosted_copy_for_sign_in_and_linking() {
        assert!(serde_json::from_str::<Locale>("\"unknown\"").is_err());
        for (lang, copy) in &*CATALOG {
            let locale = serde_json::from_value(serde_json::json!(lang)).unwrap();
            for (kind, title, action) in [
                (Kind::SignIn, &copy.sign_in_title, &copy.sign_in_action),
                (Kind::Link, &copy.link_title, &copy.link_action),
                (Kind::Totp, &copy.totp_title, &copy.totp_action),
            ] {
                let message = SignInMessage::render(
                    "Relay",
                    "https://relay.example.test",
                    &"01".repeat(32),
                    locale,
                    kind,
                );
                assert_eq!(message.subject, format!("{title} · Relay"));
                assert!(message.html.contains(&format!("lang=\"{}\"", escape(lang))));
                assert!(message.html.contains(&format!(">{}</a>", escape(action))));
                for text in [&copy.intro, &copy.expiry, &copy.ignore] {
                    assert!(message.html.contains(&escape(text)));
                    assert!(message.plain.contains(text));
                }
            }
        }
    }
}
