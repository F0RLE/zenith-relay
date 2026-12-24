use super::super::proto::{Field, fields};
use super::{BAD_WIRE, Result, Value, json};

/// Usage may arrive in separate cumulative snapshots. Missing counters are
/// not a zero-cost receipt. Prefer exact integers to the optional float metrics.
#[derive(Default)]
pub(super) struct Usage {
    exact: [Option<u64>; 4],
    metrics: [Option<u64>; 4],
}

impl Usage {
    pub(super) fn observe(&mut self, bytes: &[u8]) -> Result<()> {
        let mut observed = [None; 4];
        for (key, value) in fields(bytes)? {
            match key {
                2..=5 => {
                    let counter = &mut observed[key as usize - 2];
                    let n = value.number()?;
                    *counter = match *counter {
                        Some(old) if key == 4 => Some(n.checked_add(old).ok_or(BAD_WIRE)?),
                        Some(_) => return Err(BAD_WIRE),
                        None => Some(n),
                    };
                }
                6 if value.number()? >= 400 => return Err(BAD_WIRE),
                _ => {}
            }
        }
        for (previous, current) in self.exact.iter_mut().zip(observed) {
            if let Some(n) = current {
                *previous = Some(n);
            }
        }
        Ok(())
    }

    pub(super) fn dimensions(&mut self, bytes: &[u8]) -> Result<()> {
        let group = fields(bytes)?;
        if !group.iter().any(|(key, value)| {
            *key == 1
                && value
                    .text()
                    .is_ok_and(|s| s.eq_ignore_ascii_case("Token Usage"))
        }) {
            return Ok(());
        }
        for (_, entry) in group.iter().filter(|(key, _)| *key == 2) {
            let metric = fields(entry.bytes()?)?;
            let Some((_, name)) = metric.iter().find(|(key, _)| *key == 5) else {
                continue;
            };
            let index = match name.text()? {
                "input_tokens" => 0,
                "output_tokens" => 1,
                "cached_input_tokens" => 3,
                _ => continue,
            };
            let (_, value) = metric.iter().find(|(key, _)| *key == 4).ok_or(BAD_WIRE)?;
            for (field, value) in fields(value.bytes()?)? {
                if field == 2 {
                    let Field::Float(n) = value else {
                        return Err(BAD_WIRE);
                    };
                    if !(0.0..=16_777_216.0).contains(&n) || n.fract() != 0.0 {
                        return Err(BAD_WIRE);
                    }
                    self.metrics[index] = Some(n as u64);
                }
            }
        }
        Ok(())
    }

    pub(super) fn value(&self) -> Result<Option<Value>> {
        let count = |i: usize| self.exact[i].or(self.metrics[i]);
        let (Some(input), Some(output)) = (count(0), count(1)) else {
            return Ok(None);
        };
        let writes = count(2).unwrap_or_default();
        let cached = count(3).unwrap_or_default();
        let prompt = input
            .checked_add(writes)
            .and_then(|n| n.checked_add(cached))
            .ok_or(BAD_WIRE)?;
        let total = prompt.checked_add(output).ok_or(BAD_WIRE)?;
        Ok(Some(json!({
            "prompt_tokens":prompt,"completion_tokens":output,"total_tokens":total,
            "prompt_tokens_details":{"cached_tokens":cached,"cache_write_tokens":writes}
        })))
    }
}
