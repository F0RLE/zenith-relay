use serde_json::Value;

/// Borrow wire items for decoding and validation without rebuilding an `input`
/// array for history lookup. Reasoning is excluded only from that comparison.
#[derive(Clone, Copy)]
pub(in crate::protocol::adapter) enum ResponsesInput<'a> {
    Text(&'a str),
    Items {
        items: &'a [Value],
        skip_reasoning: bool,
    },
    Other(&'a Value),
}

impl<'a> ResponsesInput<'a> {
    pub fn from_request(body: &'a Value) -> Self {
        Self::from(body.get("input").unwrap_or(&Value::Null))
    }

    pub fn from_items(items: &'a [Value]) -> Self {
        Self::Items {
            items,
            skip_reasoning: false,
        }
    }

    pub fn without_reasoning(self) -> Self {
        match self {
            Self::Items { items, .. } => Self::Items {
                items,
                skip_reasoning: true,
            },
            _ => self,
        }
    }

    pub fn items(self) -> impl Iterator<Item = &'a Value> {
        let (items, skip_reasoning) = match self {
            Self::Items {
                items,
                skip_reasoning,
            } => (items, skip_reasoning),
            _ => (&[][..], false),
        };
        items.iter().filter(move |item| {
            !skip_reasoning || item.get("type").and_then(Value::as_str) != Some("reasoning")
        })
    }
}

impl<'a> From<&'a Value> for ResponsesInput<'a> {
    fn from(value: &'a Value) -> Self {
        match value {
            Value::String(text) => Self::Text(text),
            Value::Array(items) => Self::from_items(items),
            _ => Self::Other(value),
        }
    }
}
