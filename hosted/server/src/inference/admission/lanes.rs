use super::{Active, Arc, Capacity, Mutex, Refusal};

#[derive(Clone, Copy)]
pub(in crate::inference) enum Lane {
    Images,
    Counting,
}

pub(in crate::inference) struct LanePermit {
    active: Arc<Mutex<Active>>,
    lane: Lane,
}

impl Drop for LanePermit {
    fn drop(&mut self) {
        if let Ok(mut active) = self.active.lock() {
            active.lanes[self.lane as usize] -= 1;
        }
    }
}

impl Capacity {
    pub(super) fn lane_limit(&self, active: &Active, lane: Lane) -> usize {
        // Let either workload borrow unused capacity. Together they leave
        // the same headroom for text as a busy workspace leaves newcomers.
        let shared = active.window.workspace_limit();
        let limits = active.window.limits;
        match lane {
            Lane::Images => shared
                .saturating_sub(active.lanes[Lane::Counting as usize])
                .min(active.window.image_limit())
                .min(limits.max_image_requests.unwrap_or(usize::MAX)),
            Lane::Counting => shared
                .saturating_sub(active.lanes[Lane::Images as usize])
                .min(limits.max_token_count_requests.unwrap_or(usize::MAX)),
        }
    }

    pub(in crate::inference) fn try_lane(&self, lane: Lane) -> Option<LanePermit> {
        let mut active = self.active.lock().ok()?;
        if active.lanes[lane as usize] >= self.lane_limit(&active, lane) {
            let reason = match lane {
                Lane::Images => Refusal::Images,
                Lane::Counting => Refusal::Counting,
            };
            active.refused[reason as usize] += 1;
            return None;
        }
        active.lanes[lane as usize] += 1;
        Some(LanePermit {
            active: self.active.clone(),
            lane,
        })
    }
}
