use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ManagementClass {
    Auth,
    Ordinary,
}

#[derive(Clone, Copy, Debug, Default)]
struct OccupiedSlots {
    total: usize,
    ordinary: usize,
}

impl OccupiedSlots {
    fn allows(self, limit: usize, reserved_auth: usize, class: ManagementClass) -> bool {
        self.total < limit
            && (class == ManagementClass::Auth || self.ordinary < limit - reserved_auth)
    }

    fn acquire(&mut self, class: ManagementClass) {
        self.total += 1;
        self.ordinary += usize::from(class == ManagementClass::Ordinary);
    }

    fn release(&mut self, class: ManagementClass) {
        self.total -= 1;
        self.ordinary -= usize::from(class == ManagementClass::Ordinary);
    }
}

/// A job scheduler and an HTTP gate each own their own budget and slots.
#[derive(Clone, Debug)]
pub(super) struct OriginCapacity {
    concurrent: usize,
    per_origin: usize,
    reserved_auth: usize,
    global: OccupiedSlots,
    origins: BTreeMap<String, OccupiedSlots>,
}

impl OriginCapacity {
    pub(super) fn new(concurrent: usize, per_origin: usize, reserved_auth: usize) -> Option<Self> {
        (concurrent > reserved_auth && per_origin > reserved_auth).then(|| Self {
            concurrent,
            per_origin,
            reserved_auth,
            global: OccupiedSlots::default(),
            origins: BTreeMap::new(),
        })
    }

    pub(super) fn allows(&self, origin: &str, class: ManagementClass) -> bool {
        self.global
            .allows(self.concurrent, self.reserved_auth, class)
            && self
                .origins
                .get(origin)
                .copied()
                .unwrap_or_default()
                .allows(self.per_origin, self.reserved_auth, class)
    }

    pub(super) fn acquire(&mut self, origin: &str, class: ManagementClass) {
        debug_assert!(self.allows(origin, class));
        self.global.acquire(class);
        self.origins
            .entry(origin.to_owned())
            .or_default()
            .acquire(class);
    }

    pub(super) fn release(&mut self, origin: &str, class: ManagementClass) {
        let occupied = self
            .origins
            .get_mut(origin)
            .expect("origin has an active slot");
        occupied.release(class);
        if occupied.total == 0 {
            self.origins.remove(origin);
        }
        self.global.release(class);
    }

    #[cfg(test)]
    pub(super) fn is_idle(&self) -> bool {
        self.global.total == 0 && self.global.ordinary == 0 && self.origins.is_empty()
    }

    #[cfg(test)]
    pub(super) fn occupied(&self) -> usize {
        self.global.total
    }

    #[cfg(test)]
    pub(super) fn origins(&self) -> impl Iterator<Item = &str> {
        self.origins.keys().map(String::as_str)
    }
}
