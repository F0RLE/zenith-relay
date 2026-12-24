//! Worker-local output *limits*, never monetary quotes. A miss, restart or
//! contended lock falls back to the configured ceiling. Nothing here is a
//! credential, continuation authority, or proof that an input will be cached.
use super::Key;
use std::{
    collections::{BTreeMap, VecDeque},
    sync::Mutex,
    time::{Duration, Instant},
};
use uuid::Uuid;
use zenith_relay_core::{
    WireApi,
    gateway::hosted::{HostedTextRequest, HostedUsage},
    usage::ReasoningLevel,
};

const MAX_SERIES: usize = 4096;
const AGE: Duration = Duration::from_secs(30 * 60);

#[derive(Clone, Eq, PartialEq, Ord, PartialOrd)]
pub(super) struct Scope {
    workspace: Uuid,
    wire: WireApi,
    model: String,
    streaming: bool,
    effort: Option<ReasoningLevel>,
    dialog: Option<[u8; 32]>,
}

impl Scope {
    pub fn new(
        workspace: Uuid,
        key: &Key,
        wire: WireApi,
        model: &str,
        streaming: bool,
        effort: Option<ReasoningLevel>,
    ) -> Self {
        Self {
            workspace,
            wire,
            model: model.into(),
            streaming,
            effort,
            dialog: key.observation.as_ref().and_then(|observation| {
                observation.tag(&workspace.to_string(), &key.id.to_string())
            }),
        }
    }
}

pub(super) struct Sample {
    scope: Scope,
    limit: u32,
}

impl Sample {
    pub fn new(workspace: Uuid, key: &Key, text: &HostedTextRequest) -> Option<Self> {
        (text.max_output_tokens > 0).then(|| Self {
            scope: Scope::new(
                workspace,
                key,
                text.wire,
                &text.model,
                text.stream,
                text.reasoning,
            ),
            limit: text.max_output_tokens,
        })
    }
}

struct Series {
    updated: Instant,
    mean: f64,
    deviation: f64,
}

impl Series {
    fn fresh(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.updated) < AGE
    }

    fn limit(&self, ceiling: u32) -> u32 {
        // Leave room for variation even for a constant or tiny sample.
        let prediction = (self.mean * 1.5 + 2.0 * self.deviation).ceil() as u32;
        prediction.clamp(ceiling.div_ceil(8), ceiling)
    }
}

#[derive(Default)]
struct History {
    series: BTreeMap<Scope, Series>,
    insertion_order: VecDeque<Scope>,
}

impl History {
    fn observe(&mut self, scope: Scope, output: u32, now: Instant) {
        let value = f64::from(output);
        if !self.series.contains_key(&scope) {
            if self.series.len() == MAX_SERIES
                && let Some(oldest) = self.insertion_order.pop_front()
            {
                self.series.remove(&oldest);
            }
            self.insertion_order.push_back(scope.clone());
        }
        let entry = self.series.entry(scope).or_insert(Series {
            updated: now,
            mean: value,
            deviation: 0.0,
        });
        if entry.fresh(now) {
            let delta = value - entry.mean;
            entry.mean += delta / 4.0;
            entry.deviation += (delta.abs() - entry.deviation) / 4.0;
        } else {
            entry.mean = value;
            entry.deviation = 0.0;
        }
        entry.updated = now;
    }
}

pub(super) struct Forecast {
    ceiling: u32,
    history: Mutex<History>,
}

impl Forecast {
    pub fn new(ceiling: usize) -> Self {
        Self {
            ceiling: u32::try_from(ceiling).expect("validated output limit"),
            history: Mutex::default(),
        }
    }

    pub fn limit(&self, scope: Scope) -> u32 {
        self.at(scope, Instant::now())
    }

    pub fn ceiling(&self) -> u32 {
        self.ceiling
    }

    fn at(&self, mut scope: Scope, now: Instant) -> u32 {
        let Ok(history) = self.history.try_lock() else {
            return self.ceiling;
        };
        let read = |key: &Scope| history.series.get(key).filter(|s| s.fresh(now));
        let mut found = read(&scope);
        if found.is_none() && scope.dialog.take().is_some() {
            found = read(&scope);
        }
        found.map_or(self.ceiling, |series| series.limit(self.ceiling))
    }

    // Invoked only after a completed response's evidence and settlement commit.
    pub fn record(&self, sample: Sample, usage: HostedUsage) {
        let [Some(input), Some(read), Some(output)] = usage.billable() else {
            return;
        };
        if !(0..=input).contains(&read) || !(0..=i64::from(sample.limit)).contains(&output) {
            return;
        }
        self.observe(sample.scope, output as u32, Instant::now());
    }

    fn observe(&self, mut scope: Scope, output: u32, now: Instant) {
        let Ok(mut history) = self.history.try_lock() else {
            return;
        };
        if scope.dialog.is_some() {
            history.observe(scope.clone(), output, now);
            scope.dialog = None;
        }
        history.observe(scope, output, now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scope() -> Scope {
        Scope {
            workspace: Uuid::nil(),
            model: "fixture".into(),
            wire: WireApi::Messages,
            streaming: false,
            effort: None,
            dialog: Some([1; 32]),
        }
    }

    #[test]
    fn conversation_first_then_comparable_fresh_units_not_other_modes() {
        let now = Instant::now();
        let f = Forecast::new(1000);
        f.record(
            Sample {
                scope: scope(),
                limit: 1000,
            },
            HostedUsage::default(),
        );
        assert_eq!(f.limit(scope()), 1000);
        f.observe(scope(), 120, now);
        assert_eq!(f.limit(scope()), 180);
        let other = Scope {
            dialog: Some([2; 32]),
            ..scope()
        };
        assert_eq!(f.limit(other.clone()), 180);
        f.observe(other.clone(), 900, now);
        assert_eq!(f.limit(scope()), 180);
        assert_eq!(f.limit(other), 1000);
        let mut shared = scope();
        shared.dialog = None;
        assert!(f.limit(shared) > 500);
        for isolated in [
            Scope {
                workspace: Uuid::from_u128(1),
                ..scope()
            },
            Scope {
                model: "other".into(),
                ..scope()
            },
            Scope {
                wire: WireApi::Gemini,
                ..scope()
            },
            Scope {
                streaming: true,
                ..scope()
            },
            Scope {
                effort: Some(ReasoningLevel::Max),
                ..scope()
            },
        ] {
            assert_eq!(f.limit(isolated), 1000);
        }
        assert_eq!(f.at(scope(), now + AGE), 1000);
        f.observe(scope(), 10, now + AGE);
        assert_eq!(f.at(scope(), now + AGE), 125);
    }

    #[test]
    fn shadow_replay_prices_the_same_known_turns_without_changing_dispatch() {
        let f = Forecast::new(1024);
        let mut baseline = Vec::new();
        let mut adaptive = Vec::new();
        let mut denials = [0, 0];
        let now = Instant::now();
        // Fixed known completions, not samples censored to fit the prediction.
        // The tariff changes halfway through; only units carry over.
        for (index, output) in [36, 85, 40, 74, 48, 93, 50, 70]
            .into_iter()
            .cycle()
            .take(80)
            .enumerate()
        {
            let price = if index < 40 { 5 } else { 9 };
            let charge = 300 + output * price;
            let limits = [f.ceiling(), f.at(scope(), now)];
            for (i, limit) in limits.into_iter().enumerate() {
                let hold = 300 + limit * price;
                assert!(hold >= charge);
                denials[i] += usize::from(hold > 2000 && charge <= 2000);
                if i == 0 {
                    baseline.push(hold - charge);
                } else {
                    adaptive.push(hold - charge);
                }
            }
            f.observe(scope(), output, now);
        }
        baseline.sort_unstable();
        adaptive.sort_unstable();
        assert!(adaptive[39] < baseline[39] && adaptive[75] < baseline[75]);
        assert_eq!(denials, [80, 1]);
        println!(
            "synthetic excess microUSD median/p95: {}/{} -> {}/{}; avoidable refusals: {denials:?}",
            baseline[39], baseline[75], adaptive[39], adaptive[75]
        );
    }

    #[test]
    fn history_is_bounded_even_with_unrelated_dialogs() {
        let f = Forecast::new(1024);
        for i in 0..=MAX_SERIES {
            let mut next = scope();
            next.workspace = Uuid::from_u128(i as u128);
            f.observe(next, 64, Instant::now());
        }
        assert_eq!(f.limit(scope()), 1024);
        let history = f.history.lock().unwrap();
        assert_eq!(history.insertion_order.len(), MAX_SERIES);
        assert_eq!(history.series.len(), MAX_SERIES);
    }
}
