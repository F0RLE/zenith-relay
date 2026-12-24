use dom_query::Document;
use serde_json::Value;

/// Parse one mailbox response. A repeated code is fine (subject and body);
/// different codes, a failed envelope or a conflicting recipient are not.
pub(super) fn parse(body: &str, email: &str) -> Option<String> {
    let body = body.trim_start_matches('\u{feff}').trim();
    let mut result = Preview { email, code: None };
    if body.starts_with(['{', '[', '"']) {
        result.json(&serde_json::from_str(body).ok()?, Field::Message)?;
    } else {
        result.message(body, true)?;
    }
    result.code
}

struct Preview<'a> {
    email: &'a str,
    code: Option<String>,
}

#[derive(Clone, Copy)]
enum Field {
    Code,
    Message,
    Other,
}

impl Preview<'_> {
    fn record(&mut self, value: &str) -> Option<()> {
        if (4..=8).contains(&value.len()) && value.bytes().all(|b| b.is_ascii_digit()) {
            if self.code.as_deref().is_some_and(|code| code != value) {
                return None;
            }
            self.code = Some(value.to_owned());
        }
        Some(())
    }

    fn json(&mut self, value: &Value, kind: Field) -> Option<()> {
        match value {
            Value::Object(fields) => {
                for (key, field) in fields {
                    let key = key.to_ascii_lowercase().replace(['_', '-'], "");
                    match key.as_str() {
                        "ok" | "success" if field == false => return None,
                        "error" if !matches!(field, Value::Null | Value::Bool(false)) => {
                            return None;
                        }
                        "recipient" | "email" | "to" => self.recipient(field)?,
                        "code" | "otp" | "passcode" | "verificationcode" | "logincode"
                        | "emailcode" => self.json(field, Field::Code)?,
                        "message" | "subject" | "body" | "text" | "html" | "content" | "data"
                        | "result" => self.json(field, Field::Message)?,
                        // Unknown fields may contain a labelled message, but not a bare code.
                        _ => self.json(field, Field::Other)?,
                    }
                }
            }
            Value::Array(items) => {
                for item in items {
                    self.json(item, kind)?;
                }
            }
            Value::Number(number) if matches!(kind, Field::Code) => {
                self.record(&number.to_string())?;
            }
            Value::String(text) if matches!(kind, Field::Code) => {
                self.record(text.trim())?;
                self.message(text, false)?;
            }
            Value::String(text) => self.message(text, matches!(kind, Field::Message))?,
            _ => {}
        }
        Some(())
    }

    fn recipient(&self, field: &Value) -> Option<()> {
        match field {
            Value::String(address) if address.contains('@') && address.trim() != self.email => {
                return None;
            }
            Value::Array(items) => {
                for item in items {
                    self.recipient(item)?;
                }
            }
            Value::Object(fields) => {
                for value in fields.values() {
                    self.recipient(value)?;
                }
            }
            _ => {}
        }
        Some(())
    }

    fn message(&mut self, text: &str, allow_bare: bool) -> Option<()> {
        if text.contains('<') && text.contains('>') {
            // No WebView, subresources, scripts, attributes or inline styles.
            let document = Document::from(text);
            document
                .select(
                    "script, style, template, noscript, iframe, svg, [hidden], [aria-hidden=true]",
                )
                .remove();
            self.text(&document.select("body").formatted_text(), allow_bare)
        } else {
            self.text(text, allow_bare)
        }
    }

    fn text(&mut self, text: &str, allow_bare: bool) -> Option<()> {
        for line in text.lines().map(str::trim) {
            if allow_bare && line.len() == 6 && line.bytes().all(|b| b.is_ascii_digit()) {
                self.record(line)?;
                continue;
            }
            // A six-digit ID in arbitrary prose is not enough without a code label.
            let lower = line.to_lowercase();
            let chinese = lower.contains("验证码");
            let words = lower.split(|c: char| {
                !matches!(c, '@' | '_' | '/')
                    && (!c.is_alphanumeric() || (chinese && !c.is_ascii()))
            });
            if chinese
                || words
                    .clone()
                    .any(|word| matches!(word, "code" | "otp" | "passcode" | "код"))
            {
                for word in words.filter(|word| word.len() == 6) {
                    self.record(word)?;
                }
            }
        }
        Some(())
    }
}
