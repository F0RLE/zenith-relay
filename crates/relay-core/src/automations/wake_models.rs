use crate::ModelRules;

/// Model permissions for the supplied account inventory, in its original order.
pub struct WakeModelInventory<'a> {
    ids: &'a [String],
    rules: ModelRules,
}

impl<'a> WakeModelInventory<'a> {
    pub fn new(ids: &'a [String], rules: ModelRules) -> Self {
        Self { ids, rules }
    }

    pub fn supports(&self, model: &str) -> bool {
        self.ids.iter().any(|id| id.eq_ignore_ascii_case(model)) && self.rules.allows(model)
    }

    pub fn allowed_ids(&self) -> impl Iterator<Item = &'a str> + '_ {
        self.ids
            .iter()
            .map(String::as_str)
            .filter(|id| self.rules.allows(id))
    }
}
