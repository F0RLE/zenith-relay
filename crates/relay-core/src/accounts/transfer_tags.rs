use super::{MAX_ACCOUNT_TAG_BYTES, MAX_ACCOUNT_TAG_CHARS, MAX_ACCOUNT_TAGS};

pub(super) fn collect_transfer_tags<'a>(
    raw_tags: impl ExactSizeIterator<Item = Option<&'a str>>,
    sensitive_values: &[Option<&str>],
) -> (Vec<&'a str>, bool) {
    let mut rejected = raw_tags.len() > MAX_ACCOUNT_TAGS;
    let mut tags = Vec::new();
    let mut remaining = MAX_ACCOUNT_TAG_BYTES;

    for raw in raw_tags.take(MAX_ACCOUNT_TAGS) {
        let Some(tag) = raw.map(str::trim) else {
            rejected = true;
            continue;
        };
        if tag.is_empty()
            || tag.chars().count() > MAX_ACCOUNT_TAG_CHARS
            || tag.chars().any(char::is_control)
            || sensitive_values
                .iter()
                .flatten()
                .filter(|sensitive| sensitive.len() >= 4)
                .any(|sensitive| tag.contains(sensitive))
        {
            rejected = true;
            continue;
        }
        if tags.contains(&tag) {
            continue;
        }
        let Some(budget) = remaining.checked_sub(tag.len()) else {
            rejected = true;
            continue;
        };
        remaining = budget;
        tags.push(tag);
    }

    (tags, rejected)
}
