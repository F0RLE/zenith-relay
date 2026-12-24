use serde::de::{self, DeserializeSeed, Deserializer, MapAccess, SeqAccess, Visitor};
use serde_json::Value;
use std::{collections::HashSet, fmt};

#[derive(Debug, PartialEq)]
pub(crate) enum ParseError {
    DuplicateField,
    Invalid,
}

pub(crate) fn parse(input: &str) -> Result<Value, ParseError> {
    parse_slice(input.as_bytes())
}

pub(crate) fn parse_slice(input: &[u8]) -> Result<Value, ParseError> {
    parse_bounded_slice(input, usize::MAX)
}

pub(crate) fn parse_bounded_slice(input: &[u8], max_values: usize) -> Result<Value, ParseError> {
    parse_with_budget(input, value_limit(max_values))
}

pub(crate) fn parse_with_budget(
    input: &[u8],
    mut accept_value: impl FnMut() -> bool,
) -> Result<Value, ParseError> {
    // Validate before materializing Value: preserve serde_json's arbitrary-precision
    // number handling without depending on its private deserializer map protocol.
    validate(input, &mut accept_value)?;
    serde_json::from_slice(input).map_err(|_| ParseError::Invalid)
}

pub(crate) fn validate_slice(input: &[u8]) -> Result<(), ParseError> {
    validate_bounded_slice(input, usize::MAX)
}

pub(crate) fn validate_bounded_slice(input: &[u8], max_values: usize) -> Result<(), ParseError> {
    validate(input, &mut value_limit(max_values))
}

fn value_limit(mut remaining: usize) -> impl FnMut() -> bool {
    move || {
        let Some(next) = remaining.checked_sub(1) else {
            return false;
        };
        remaining = next;
        true
    }
}

fn validate(input: &[u8], accept_value: &mut dyn FnMut() -> bool) -> Result<(), ParseError> {
    let mut state = Validation {
        duplicate: false,
        accept_value,
    };
    let mut deserializer = serde_json::Deserializer::from_slice(input);
    UniqueFields(&mut state)
        .deserialize(&mut deserializer)
        .map_err(|_| ParseError::Invalid)?;
    deserializer.end().map_err(|_| ParseError::Invalid)?;
    if state.duplicate {
        return Err(ParseError::DuplicateField);
    }
    Ok(())
}

struct Validation<'a> {
    duplicate: bool,
    accept_value: &'a mut dyn FnMut() -> bool,
}

struct UniqueFields<'a, 'b>(&'a mut Validation<'b>);

impl<'de> DeserializeSeed<'de> for UniqueFields<'_, '_> {
    type Value = ();

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<(), D::Error> {
        if !(self.0.accept_value)() {
            return Err(de::Error::custom("too many JSON values"));
        }
        deserializer.deserialize_any(UniqueFieldsVisitor(self.0))
    }
}

struct UniqueFieldsVisitor<'a, 'b>(&'a mut Validation<'b>);

impl<'de> Visitor<'de> for UniqueFieldsVisitor<'_, '_> {
    type Value = ();

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("JSON with unique object fields")
    }

    fn visit_bool<E: de::Error>(self, _value: bool) -> Result<(), E> {
        Ok(())
    }

    fn visit_i64<E: de::Error>(self, _value: i64) -> Result<(), E> {
        Ok(())
    }

    fn visit_u64<E: de::Error>(self, _value: u64) -> Result<(), E> {
        Ok(())
    }

    fn visit_f64<E: de::Error>(self, _value: f64) -> Result<(), E> {
        Ok(())
    }

    fn visit_str<E: de::Error>(self, _value: &str) -> Result<(), E> {
        Ok(())
    }

    fn visit_unit<E: de::Error>(self) -> Result<(), E> {
        Ok(())
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut sequence: A) -> Result<(), A::Error> {
        while sequence.next_element_seed(UniqueFields(self.0))?.is_some() {}
        Ok(())
    }

    fn visit_map<A: MapAccess<'de>>(self, mut object: A) -> Result<(), A::Error> {
        let mut keys = HashSet::new();
        while let Some(key) = object.next_key::<String>()? {
            // MapAccess already decodes escapes, including Unicode equivalents.
            if !keys.insert(key) {
                self.0.duplicate = true;
            }
            object.next_value_seed(UniqueFields(self.0))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_validation_counts_nested_values_without_relaxing_unique_fields() {
        let input = br#"{"items":[0,{"data":null}]}"#;
        assert!(parse_bounded_slice(input, 5).is_ok());
        assert_eq!(parse_bounded_slice(input, 4), Err(ParseError::Invalid));
        assert_eq!(
            parse_bounded_slice(br#"{"key":null,"\u006bey":0}"#, 3),
            Err(ParseError::DuplicateField)
        );
    }

    #[test]
    fn strict_validation_preserves_arbitrary_precision_numbers() {
        let input = r#"{"fraction":1.2345678901234567890123456789,"integer":123456789012345678901234567890,"exponent":1e400}"#;
        assert_eq!(
            parse(input).unwrap(),
            serde_json::from_str::<Value>(input).unwrap()
        );
        for input in ["NaN", "Infinity", "-Infinity"] {
            assert!(matches!(parse(input), Err(ParseError::Invalid)));
        }
    }
}
