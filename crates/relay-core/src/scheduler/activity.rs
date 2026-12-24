use super::rotation::RotationOperation;
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum InFlightLane {
    Text,
    Image,
}

impl From<RotationOperation> for InFlightLane {
    fn from(operation: RotationOperation) -> Self {
        match operation {
            RotationOperation::Image => Self::Image,
            RotationOperation::Text
            | RotationOperation::Compaction
            | RotationOperation::Metadata => Self::Text,
        }
    }
}

#[derive(Clone, Debug, Default)]
struct LaneActivity {
    in_flight: u32,
    dispatches: u64,
    models: BTreeMap<String, u32>,
}

#[derive(Clone, Debug, Default)]
pub(super) struct SchedulerActivity {
    candidates: BTreeMap<String, [LaneActivity; 2]>,
}

impl SchedulerActivity {
    pub(super) fn remove_candidate(&mut self, candidate_id: &str) {
        self.candidates.remove(candidate_id);
    }

    pub(super) fn reserve(&mut self, candidate_id: &str, model_key: &str, lane: InFlightLane) {
        let state =
            &mut self.candidates.entry(candidate_id.to_string()).or_default()[lane as usize];
        state.in_flight = state.in_flight.saturating_add(1);
        let request_count = state.models.entry(model_key.to_owned()).or_default();
        *request_count = request_count.saturating_add(1);
    }

    pub(super) fn record_dispatch(&mut self, candidate_id: &str, lane: InFlightLane) {
        if let Some(lanes) = self.candidates.get_mut(candidate_id) {
            let state = &mut lanes[lane as usize];
            state.dispatches = state.dispatches.saturating_add(1);
        }
    }

    pub(super) fn release(
        &mut self,
        candidate_id: &str,
        model_key: &str,
        lane: InFlightLane,
    ) -> bool {
        let Some(lanes) = self.candidates.get_mut(candidate_id) else {
            return false;
        };
        let state = &mut lanes[lane as usize];
        let Some(model_count) = state.models.get_mut(model_key) else {
            return false;
        };
        *model_count -= 1;
        if *model_count == 0 {
            state.models.remove(model_key);
        }
        state.in_flight -= 1;
        if lanes
            .iter()
            .all(|lane| lane.in_flight == 0 && lane.dispatches == 0)
        {
            self.candidates.remove(candidate_id);
        }
        true
    }

    pub(super) fn in_flight_count(&self, candidate_id: &str, lane: InFlightLane) -> u32 {
        self.candidates
            .get(candidate_id)
            .map_or(0, |lanes| lanes[lane as usize].in_flight)
    }

    pub(super) fn active_request_count(&self, candidate_id: &str) -> u32 {
        self.candidates
            .get(candidate_id)
            .map_or(0, |[text, image]| {
                text.in_flight.saturating_add(image.in_flight)
            })
    }

    pub(super) fn active_models_for(&self, candidate_id: &str) -> Vec<(String, u32)> {
        let Some(lanes) = self.candidates.get(candidate_id) else {
            return Vec::new();
        };
        let mut active_models: BTreeMap<&str, u32> = BTreeMap::new();
        for lane in lanes {
            for (model, request_count) in &lane.models {
                let count = active_models.entry(model).or_default();
                *count = count.saturating_add(*request_count);
            }
        }
        active_models
            .into_iter()
            .filter(|(model, count)| !model.is_empty() && *count > 0)
            .map(|(model, count)| (model.to_owned(), count))
            .collect()
    }

    pub(super) fn dispatch_count(&self, candidate_id: &str, lane: InFlightLane) -> u64 {
        self.candidates
            .get(candidate_id)
            .map_or(0, |lanes| lanes[lane as usize].dispatches)
    }
}

#[cfg(test)]
mod tests {
    use super::{InFlightLane, SchedulerActivity};

    #[test]
    fn keeps_text_and_image_activity_separate() {
        let mut activity = SchedulerActivity::default();
        activity.reserve("candidate", "gpt-5", InFlightLane::Text);
        activity.reserve("candidate", "gpt-image-2", InFlightLane::Image);

        assert_eq!(activity.in_flight_count("candidate", InFlightLane::Text), 1);
        assert_eq!(
            activity.in_flight_count("candidate", InFlightLane::Image),
            1
        );

        assert!(activity.release("candidate", "gpt-image-2", InFlightLane::Image));
        assert_eq!(activity.in_flight_count("candidate", InFlightLane::Text), 1);
        assert_eq!(
            activity.in_flight_count("candidate", InFlightLane::Image),
            0
        );
    }

    #[test]
    fn groups_active_requests_by_model_across_lanes() {
        let mut activity = SchedulerActivity::default();
        activity.reserve("candidate", "gpt-5", InFlightLane::Text);
        activity.reserve("candidate", "gpt-5", InFlightLane::Image);
        activity.reserve("candidate", "claude-opus-5", InFlightLane::Text);

        assert_eq!(activity.active_request_count("candidate"), 3);
        assert_eq!(
            activity.active_models_for("candidate"),
            vec![("claude-opus-5".to_string(), 1), ("gpt-5".to_string(), 2)],
        );

        assert!(activity.release("candidate", "gpt-5", InFlightLane::Text));
        assert_eq!(
            activity.active_models_for("candidate"),
            vec![("claude-opus-5".to_string(), 1), ("gpt-5".to_string(), 1)],
        );
    }

    #[test]
    fn release_requires_the_reserved_model_and_lane() {
        let mut activity = SchedulerActivity::default();
        activity.reserve("candidate", "a-text-model", InFlightLane::Text);
        activity.reserve("candidate", "z-image-model", InFlightLane::Image);

        assert!(!activity.release("candidate", "a-text-model", InFlightLane::Image));
        assert!(!activity.release("candidate", "missing-model", InFlightLane::Text));
        assert_eq!(activity.active_request_count("candidate"), 2);
        assert!(activity.release("candidate", "z-image-model", InFlightLane::Image));
        assert_eq!(
            activity.active_models_for("candidate"),
            vec![("a-text-model".to_string(), 1)],
        );
        assert_eq!(activity.in_flight_count("candidate", InFlightLane::Text), 1);
        assert_eq!(
            activity.in_flight_count("candidate", InFlightLane::Image),
            0
        );
    }

    #[test]
    fn removes_all_activity_for_a_removed_candidate() {
        let mut activity = SchedulerActivity::default();
        activity.reserve("removed", "gpt-5", InFlightLane::Text);
        activity.reserve("removed", "gpt-image-2", InFlightLane::Image);
        activity.reserve("kept", "gpt-5", InFlightLane::Text);
        activity.record_dispatch("removed", InFlightLane::Text);
        activity.record_dispatch("removed", InFlightLane::Image);

        activity.remove_candidate("removed");

        assert_eq!(activity.active_request_count("removed"), 0);
        assert!(activity.active_models_for("removed").is_empty());
        assert_eq!(activity.dispatch_count("removed", InFlightLane::Text), 0);
        assert_eq!(activity.dispatch_count("removed", InFlightLane::Image), 0);
        assert_eq!(activity.in_flight_count("kept", InFlightLane::Text), 1);
    }

    #[test]
    fn reservations_and_metadata_reads_do_not_count_as_dispatches() {
        let mut activity = SchedulerActivity::default();
        activity.reserve("candidate", "gpt-5", InFlightLane::Text);
        activity.reserve("candidate", "gpt-image-2", InFlightLane::Image);
        assert_eq!(activity.dispatch_count("candidate", InFlightLane::Text), 0);
        assert_eq!(activity.dispatch_count("candidate", InFlightLane::Image), 0);
        activity.record_dispatch("candidate", InFlightLane::Text);
        assert_eq!(activity.dispatch_count("candidate", InFlightLane::Text), 1);
        assert_eq!(activity.active_request_count("candidate"), 2);
        assert!(activity.release("candidate", "gpt-5", InFlightLane::Text));
        assert!(activity.release("candidate", "gpt-image-2", InFlightLane::Image));
        assert!(activity.active_models_for("candidate").is_empty());
        assert_eq!(activity.dispatch_count("candidate", InFlightLane::Text), 1);
    }
}
