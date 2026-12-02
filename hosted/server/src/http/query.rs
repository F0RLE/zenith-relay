use serde::Deserialize;

pub(crate) fn parse_bounded_query<'a, T: Deserialize<'a>>(
    raw: Option<&'a str>,
    max_bytes: usize,
) -> Result<T, ()> {
    let raw = raw.unwrap_or_default();
    if raw.len() > max_bytes {
        return Err(());
    }
    serde_urlencoded::from_str(raw).map_err(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Filter {
        value: Option<String>,
    }

    #[test]
    fn bounds_the_encoded_query_before_decoding() {
        let raw = "value=%C3%A9";
        let parsed = parse_bounded_query::<Filter>(Some(raw), raw.len()).unwrap();
        assert_eq!(parsed.value.as_deref(), Some("é"));
        assert!(parse_bounded_query::<Filter>(Some(raw), raw.len() - 1).is_err());
        let absent = parse_bounded_query::<Filter>(None, 0).unwrap();
        assert!(absent.value.is_none());
    }

    #[test]
    fn keeps_the_filters_serde_validation() {
        for raw in ["unknown=x", "value=a&value=b"] {
            assert!(parse_bounded_query::<Filter>(Some(raw), raw.len()).is_err());
        }
    }
}
