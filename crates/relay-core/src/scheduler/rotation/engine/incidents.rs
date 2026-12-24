//! Carry only typed SIWC peer-close evidence across a local router swap.
use super::*;

pub(crate) struct SiwcIncident {
    pub(crate) id: String,
    pub(crate) revision: crate::accounts::TokenDispatchRevision,
    capacity_key: String,
    route_key: String,
    route: RotationRoute,
    closes: health::InternalCloses,
    not_before_ms: u64,
}

impl RotationEngine {
    pub(crate) fn siwc_incidents(&self, now_ms: u64) -> Vec<SiwcIncident> {
        self.circuits
            .entries()
            .filter_map(|(id, key, circuit)| {
                let revision = circuit.close_revision.as_ref()?;
                circuit.internal_close_evidence(now_ms)?;
                let candidate = self.candidate(id)?;
                let mut deadline = circuit.not_before_ms?;
                if circuit.half_open_lease.is_some() {
                    // An old router may still be serving its trial. Never copy
                    // a live permit or start another trial at publication.
                    let pause = circuit.internal_closes.pause_ms();
                    deadline =
                        deadline.max(now_ms.saturating_add(pause.max(FIRST_TRANSIENT_PACING_MS)));
                }
                Some(SiwcIncident {
                    id: id.to_owned(),
                    revision: revision.clone(),
                    capacity_key: candidate.capacity_key.clone(),
                    route_key: key.to_owned(),
                    route: candidate.routes.get(key)?.clone(),
                    closes: circuit.internal_closes,
                    not_before_ms: deadline,
                })
            })
            .collect()
    }

    pub(crate) fn restore_siwc_incident(&mut self, incident: SiwcIncident) {
        let Some(candidate) = self.candidate(&incident.id) else {
            return;
        };
        if candidate.capacity_key != incident.capacity_key
            || candidate.routes.get(&incident.route_key) != Some(&incident.route)
            || self
                .circuits
                .get(&incident.id, &incident.route_key)
                .is_some()
        {
            return;
        }
        let circuit = self.circuits.ensure(&incident.id, &incident.route_key);
        circuit.internal_closes = incident.closes;
        circuit.close_revision = Some(incident.revision);
        circuit.not_before_ms = Some(incident.not_before_ms);
        circuit.state = if incident.closes.quarantined() {
            CircuitState::Open
        } else {
            CircuitState::Degraded
        };
    }
}
