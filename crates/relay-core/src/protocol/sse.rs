// Relay's per-event memory budget, not a limit on the whole response.
pub(crate) const MAX_EVENT_BYTES: usize = 64 * 1024 * 1024;

const JSON_EVENT_END: &[u8] = b"\n\n";

fn json_event_prefix(name: Option<&str>) -> impl Iterator<Item = &[u8]> {
    name.map(|name| [b"event: ".as_slice(), name.as_bytes(), b"\n"])
        .into_iter()
        .flatten()
        .chain([b"data: ".as_slice()])
}

pub(crate) fn append_json_event(
    output: &mut Vec<u8>,
    name: Option<&str>,
    payload: &serde_json::Value,
) {
    for field in json_event_prefix(name) {
        output.extend_from_slice(field);
    }
    serde_json::to_writer(&mut *output, payload).expect("JSON event serializes into a byte buffer");
    output.extend_from_slice(JSON_EVENT_END);
}

pub(crate) fn json_event_fits(
    name: Option<&str>,
    payload: &serde_json::Value,
    limit: usize,
) -> bool {
    let overhead = json_event_prefix(name).map(<[u8]>::len).sum::<usize>() + JSON_EVENT_END.len();
    limit
        .checked_sub(overhead)
        .and_then(|budget| crate::json_size::serialized_len(payload, budget))
        .is_some()
}

pub(crate) fn event_end(bytes: &[u8]) -> Option<usize> {
    event_end_from(bytes, 0)
}

/// Walks an append-only buffer without rescanning unfinished event prefixes.
#[derive(Default)]
pub(crate) struct EventCursor {
    consumed: usize,
    scanned_tail: usize,
}

impl EventCursor {
    /// Starts with a previously scanned incomplete event prefix.
    pub(crate) fn after_incomplete_prefix(len: usize) -> Self {
        Self {
            consumed: 0,
            scanned_tail: len,
        }
    }

    pub(crate) fn consumed(&self) -> usize {
        self.consumed
    }

    pub(crate) fn next<'a>(&mut self, bytes: &'a [u8]) -> Option<&'a [u8]> {
        let tail = &bytes[self.consumed..];
        // Revisit the previous tail's last byte for a split CRLF.
        let Some(end) = event_end_from(tail, self.scanned_tail.saturating_sub(1)) else {
            self.scanned_tail = tail.len();
            return None;
        };
        self.consumed += end;
        self.scanned_tail = 0;
        Some(&tail[..end])
    }
}

fn event_end_from(bytes: &[u8], mut offset: usize) -> Option<usize> {
    while let Some((length, end)) = line_end(&bytes[offset..]) {
        let position = offset + length;
        offset += end;
        if position == 0
            || bytes[position - 1] == b'\n'
            || (bytes[position - 1] == b'\r' && bytes[position] != b'\n')
        {
            return Some(offset);
        }
    }
    None
}

/// Removes the next complete SSE event, including its blank-line terminator.
#[cfg(test)]
pub(crate) fn take_event(pending: &mut Vec<u8>) -> Option<Vec<u8>> {
    let end = event_end(pending)?;
    Some(pending.drain(..end).collect())
}

pub(crate) fn lines(mut bytes: &[u8]) -> impl Iterator<Item = &[u8]> {
    bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    std::iter::from_fn(move || {
        if bytes.is_empty() {
            return None;
        }
        let (length, end) = line_end(bytes).unwrap_or((bytes.len(), bytes.len()));
        let line = &bytes[..length];
        bytes = &bytes[end..];
        Some(line)
    })
}

pub(crate) fn event_data(sse_event: &[u8]) -> std::borrow::Cow<'_, [u8]> {
    let mut payloads = lines(sse_event)
        .filter_map(|line| line.strip_prefix(b"data:"))
        .map(|payload| payload.strip_prefix(b" ").unwrap_or(payload));
    let mut data = std::borrow::Cow::Borrowed(payloads.next().unwrap_or_default());
    for payload in payloads {
        let data_bytes = data.to_mut();
        data_bytes.push(b'\n');
        data_bytes.extend_from_slice(payload);
    }
    data
}

fn line_end(bytes: &[u8]) -> Option<(usize, usize)> {
    // Empty lines delimit every event; do not invoke a search for a delimiter
    // already at the front (also common when resuming a fragmented CRLF).
    let position = match bytes.first()? {
        b'\r' | b'\n' => 0,
        _ => memchr::memchr2(b'\r', b'\n', bytes)?,
    };
    let crlf = bytes[position] == b'\r' && bytes.get(position + 1) == Some(&b'\n');
    // CR is a complete SSE terminator by itself. If its optional LF arrives
    // after dispatch, the next frame contains a harmless empty leading line.
    Some((position, position + 1 + usize::from(crlf)))
}

/// Delivers each complete SSE event until `stop` is true.
/// `pending` must be empty or the incomplete tail returned by a previous call.
/// Bytes after the stopping event are discarded. An already stopped caller
/// does not append `bytes`.
pub(crate) fn consume_frames<T>(
    pending: &mut Vec<u8>,
    bytes: &[u8],
    state: &mut T,
    stop: impl Fn(&T) -> bool,
    mut handle: impl FnMut(&mut T, &[u8]),
) {
    if stop(state) {
        return;
    }
    let mut cursor = EventCursor::after_incomplete_prefix(pending.len());
    let direct = pending.is_empty();
    let frames = if direct {
        bytes
    } else {
        pending.extend_from_slice(bytes);
        pending.as_slice()
    };
    while let Some(frame) = cursor.next(frames) {
        handle(state, frame);
        if stop(state) {
            pending.clear();
            return;
        }
    }
    if direct {
        pending.extend_from_slice(&bytes[cursor.consumed()..]);
    } else {
        pending.drain(..cursor.consumed());
    }
}

/// Feeds `bytes` through an SSE buffer that cannot be borrowed with its owner.
/// The caller moves the buffer out and stores the returned tail.
pub(crate) fn push_pending_frames<T>(
    mut pending: Vec<u8>,
    bytes: &[u8],
    state: &mut T,
    stop: impl Fn(&T) -> bool,
    handle: impl FnMut(&mut T, &[u8]),
) -> Result<Vec<u8>, ()> {
    consume_bounded_frames(&mut pending, bytes, MAX_EVENT_BYTES, state, stop, handle)?;
    Ok(pending)
}

pub(crate) fn consume_bounded_frames<T>(
    pending: &mut Vec<u8>,
    mut bytes: &[u8],
    limit: usize,
    state: &mut T,
    stop: impl Fn(&T) -> bool,
    mut handle: impl FnMut(&mut T, &[u8]),
) -> Result<(), ()> {
    while !bytes.is_empty() && !stop(state) {
        let available = limit.saturating_sub(pending.len());
        if available == 0 {
            pending.clear();
            return Err(());
        }
        let count = available.min(bytes.len());
        consume_frames(pending, &bytes[..count], state, &stop, &mut handle);
        bytes = &bytes[count..];
    }
    Ok(())
}

#[cfg(test)]
#[path = "sse/throughput_tests.rs"]
mod throughput_tests;

#[cfg(test)]
#[path = "sse/limits_tests.rs"]
mod limits_tests;

#[cfg(test)]
#[path = "sse/fragmentation_tests.rs"]
mod fragmentation_tests;

#[cfg(test)]
mod tests {
    use super::{append_json_event, consume_frames, event_data, event_end, json_event_fits, lines};

    #[test]
    fn json_event_limit_uses_the_exact_encoded_frame_length() {
        let payload: serde_json::Value = serde_json::from_str(
            r#"{"text":"строка\n\u0000\"","precise":123456789012345678901234567890}"#,
        )
        .unwrap();
        for name in [None, Some(""), Some("response.output_text.delta")] {
            let prefix = name
                .map(|name| format!("event: {name}\n"))
                .unwrap_or_default();
            let expected = format!("{prefix}data: {payload}\n\n");
            let mut encoded = Vec::new();
            append_json_event(&mut encoded, name, &payload);
            assert_eq!(encoded, expected.as_bytes());
            assert!(json_event_fits(name, &payload, encoded.len()));
            assert!(!json_event_fits(name, &payload, encoded.len() - 1));
            assert!(!json_event_fits(name, &payload, 0));
        }
    }

    #[test]
    fn initial_utf8_bom_does_not_hide_the_first_sse_field() {
        let frame = b"\xef\xbb\xbfdata: {\"synthetic\":true}\r\n\r\n";
        assert_eq!(event_data(frame).as_ref(), b"{\"synthetic\":true}");
        assert_eq!(event_end(frame), Some(frame.len()));
    }

    #[test]
    fn data_preserves_empty_lines_and_only_strips_one_optional_space() {
        for ending in ["\n", "\r\n", "\r"] {
            let event = [
                "event: synthetic",
                "data:",
                "data:  text ",
                ": comment",
                "data:",
                "",
                "",
            ]
            .join(ending);
            assert_eq!(event_data(event.as_bytes()).as_ref(), b"\n text \n");
        }
    }

    #[test]
    fn single_data_line_borrows_its_payload() {
        for ending in ["\n", "\r\n", "\r"] {
            let event = format!("event: delta{ending}data: {{\"text\":\"hello\"}}{ending}{ending}");
            let data = event_data(event.as_bytes());
            assert!(matches!(data, std::borrow::Cow::Borrowed(_)));
            assert_eq!(data.as_ref(), b"{\"text\":\"hello\"}");
            assert!(std::ptr::eq(
                data.as_ptr(),
                event.as_bytes()[event.find('{').unwrap()..].as_ptr()
            ));
        }
    }

    #[test]
    fn finds_lf_and_crlf_sse_event_boundaries() {
        assert_eq!(event_end(b"data: one\n\nnext"), Some(11));
        assert_eq!(event_end(b"data: one\r\n\r\nnext"), Some(13));
        assert_eq!(event_end(b"data: one\n"), None);
    }

    #[test]
    fn mixed_line_endings_always_select_the_first_event() {
        for first in [
            b"data: one\n\n".as_slice(),
            b"data: one\r\n\r\n",
            b"data: one\n\r\n",
            b"data: one\r\n\n",
        ] {
            for second in [b"data: two\n\n".as_slice(), b"data: two\r\n\r\n"] {
                let joined = [first, second].concat();
                assert_eq!(event_end(&joined), Some(first.len()));
                assert_eq!(event_end(&joined[first.len()..]), Some(second.len()));
            }
        }
    }

    #[test]
    fn split_crlf_delimiter_accepts_a_complete_cr_terminated_blank_line() {
        let frame = b"data: one\r\n\r\n";
        for end in 0..frame.len() - 1 {
            assert_eq!(event_end(&frame[..end]), None);
        }
        assert_eq!(event_end(&frame[..frame.len() - 1]), Some(frame.len() - 1));
        assert_eq!(event_end(frame), Some(frame.len()));
    }

    #[test]
    fn recognizes_every_pair_of_sse_line_terminators() {
        for line in ["\n", "\r\n", "\r"] {
            for blank in ["\n", "\r\n", "\r"] {
                // Adjacent CR + LF is one terminator, not a blank line.
                if line == "\r" && blank == "\n" {
                    continue;
                }
                let frame = format!("data: {{}}{line}{blank}");
                assert_eq!(event_end(frame.as_bytes()), Some(frame.len()));
                let combined = format!("{frame}data: {{}}\n\n");
                assert_eq!(event_end(combined.as_bytes()), Some(frame.len()));
            }
        }
    }

    #[test]
    fn fragmented_mixed_endings_never_merge_data_from_separate_events() {
        let input = b"event: synthetic\rdata: {\n data\r\ndata: }\n\rdata: {}\r\ndata: \r\n\r\ndata: []\r\r";
        for chunk_size in 1..=input.len() {
            let mut pending = Vec::new();
            let mut events = Vec::new();
            for chunk in input.chunks(chunk_size) {
                consume_frames(
                    &mut pending,
                    chunk,
                    &mut events,
                    |_| false,
                    |events, frame| {
                        let event_data_lines = lines(frame)
                            .filter_map(|line| line.strip_prefix(b"data:"))
                            .map(<[u8]>::to_vec)
                            .collect::<Vec<_>>();
                        if !event_data_lines.is_empty() {
                            events.push(event_data_lines);
                        }
                    },
                );
            }
            assert!(pending.is_empty(), "chunk size {chunk_size}");
            assert_eq!(
                events,
                vec![
                    vec![b" {".to_vec(), b" }".to_vec()],
                    vec![b" {}".to_vec(), b" ".to_vec()],
                    vec![b" []".to_vec()]
                ]
            );
        }
    }

    #[test]
    fn consume_frames_keeps_an_incomplete_tail_and_discards_after_stop() {
        let mut pending = Vec::new();
        let mut seen = Vec::new();
        consume_frames(
            &mut pending,
            b"data: one\n\ndata: two",
            &mut (),
            |_| false,
            |_, event| seen.push(event.to_vec()),
        );
        assert_eq!(seen, vec![b"data: one\n\n".to_vec()]);
        assert_eq!(pending, b"data: two");

        let mut delivered = 0;
        consume_frames(
            &mut pending,
            b"\n\ndata: three\n\n",
            &mut delivered,
            |delivered| *delivered > 0,
            |delivered, _| *delivered += 1,
        );
        assert_eq!(delivered, 1);
        assert!(pending.is_empty());

        let mut stopped = true;
        let mut handled = false;
        consume_frames(
            &mut pending,
            b"data: ignored\n\n",
            &mut stopped,
            |stopped| *stopped,
            |_, _| handled = true,
        );
        assert!(pending.is_empty());
        assert!(!handled);
    }

    #[test]
    fn consume_frames_borrows_complete_events_directly_from_the_input() {
        let first = b"data: first\n\n";
        let second = b"data: second\r\n\r\n";
        let tail = b"data: partial";
        let input = [first.as_slice(), second, tail].concat();
        let mut pending = Vec::new();
        let start = input.as_ptr();
        let mut seen = Vec::new();
        consume_frames(
            &mut pending,
            &input,
            &mut seen,
            |_| false,
            |seen, frame| seen.push((frame.as_ptr(), frame.to_vec())),
        );
        assert_eq!(seen[0], (start, first.to_vec()));
        assert_eq!(seen[1], (start.wrapping_add(first.len()), second.to_vec()));
        assert_eq!(pending, tail);
    }

    #[test]
    fn complete_frame_chunks_never_allocate_a_pending_buffer() {
        let mut pending = Vec::new();
        let mut delivered = 0;
        for frame in [b"data: one\n\n".as_slice(), b"data: two\r\n\r\n"] {
            consume_frames(
                &mut pending,
                frame,
                &mut delivered,
                |_| false,
                |total, event| *total += event.len(),
            );
            assert!(pending.is_empty());
            assert_eq!(pending.capacity(), 0);
        }
        assert_eq!(delivered, 24);
    }
}
