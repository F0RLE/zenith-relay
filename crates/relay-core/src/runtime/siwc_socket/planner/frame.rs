use super::FrameMeasurement;
use crate::usage::InputItemKind;
use serde_json::Value;
use serde_json::ser::{CompactFormatter, Formatter};

pub(super) fn encode(request: &Value, diagnostics: bool) -> (String, Option<FrameMeasurement>) {
    if !diagnostics {
        return (
            serde_json::to_string(request).expect("JSON serializes"),
            None,
        );
    }
    let mut frame = Vec::with_capacity(128);
    let sizes = measure(request, &mut frame).expect("JSON serializes");
    (
        String::from_utf8(frame).expect("JSON is UTF-8"),
        Some(sizes),
    )
}

// Observe the final object after history trimming and catalog rewrites. Keep
// serde_json's compact encoding and insertion order without serializing twice.
fn measure(request: &Value, frame: &mut Vec<u8>) -> std::io::Result<FrameMeasurement> {
    let mut measurement = FrameMeasurement::default();
    let sizes = &mut measurement.parts;
    let mut formatter = CompactFormatter;
    formatter.begin_object(frame)?;
    let object = request.as_object().expect("parsed request object");
    for (index, (key, value)) in object.iter().enumerate() {
        formatter.begin_object_key(frame, index == 0)?;
        serde_json::to_writer(&mut *frame, key)?;
        formatter.end_object_key(frame)?;
        formatter.begin_object_value(frame)?;
        let start = frame.len();
        if let ("input", Some(items)) = (key.as_str(), value.as_array()) {
            let before = sizes.tools + sizes.instructions;
            formatter.begin_array(frame)?;
            for (i, item) in items.iter().enumerate() {
                formatter.begin_array_value(frame, i == 0)?;
                let item_start = frame.len();
                serde_json::to_writer(&mut *frame, item)?;
                let bytes = (frame.len() - item_start) as u64;
                match InputItemKind::classify(item) {
                    InputItemKind::Catalog => sizes.tools += bytes,
                    InputItemKind::Instruction => sizes.instructions += bytes,
                    InputItemKind::Conversation => {}
                }
                formatter.end_array_value(frame)?;
            }
            formatter.end_array(frame)?;
            let classified = sizes.tools + sizes.instructions - before;
            sizes.input = (frame.len() - start) as u64 - classified;
        } else {
            serde_json::to_writer(&mut *frame, value)?;
            let bytes = (frame.len() - start) as u64;
            match key.as_str() {
                "tools" => {
                    sizes.tools += bytes;
                    if value.as_array().is_some_and(|tools| !tools.is_empty()) {
                        measurement.root_tools = Some(bytes);
                    }
                }
                "instructions" => sizes.instructions += bytes,
                _ => {}
            }
        }
        formatter.end_object_value(frame)?;
    }
    formatter.end_object(frame)?;
    sizes.other = frame.len() as u64 - sizes.tools - sizes.input - sizes.instructions;
    Ok(measurement)
}
