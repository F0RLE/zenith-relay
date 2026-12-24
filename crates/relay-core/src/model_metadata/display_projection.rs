use super::{ModelDisplayIdentity, ModelMetadataCatalog, catalog::ModelReference, order};
use std::{borrow::Borrow, cell::OnceCell, collections::BTreeMap};

pub(crate) struct ModelPresentation<'a> {
    pub(crate) reference: ModelReference<'a>,
    provider: Option<String>,
    provider_from_reference: bool,
    order: OnceCell<order::ModelOrderKey>,
}

impl<'a> ModelPresentation<'a> {
    pub(super) fn new(
        reference: ModelReference<'a>,
        provider: Option<String>,
        provider_from_reference: bool,
    ) -> Self {
        Self {
            reference,
            provider,
            provider_from_reference,
            order: OnceCell::new(),
        }
    }

    pub(crate) fn display_provider(&self) -> Option<&str> {
        self.provider.as_deref()
    }

    fn protocol_group(&self) -> Option<&str> {
        self.display_provider()
            .filter(|_| self.provider_from_reference)
    }

    fn order_key(&self, model: &str) -> &order::ModelOrderKey {
        self.order
            .get_or_init(|| self.reference.order_key(model, self.provider.clone()))
    }

    pub(super) fn into_order_key(self, model: &str) -> order::ModelOrderKey {
        self.order
            .into_inner()
            .unwrap_or_else(|| self.reference.order_key(model, self.provider))
    }
}

/// Presentation work shared only inside one immutable catalog projection.
/// This never retains routing, entitlement, quota, or a mutable catalog handle.
pub(crate) struct DisplayProjection<'a> {
    catalog: &'a ModelMetadataCatalog,
    entries: BTreeMap<String, ModelPresentation<'a>>,
}

impl<'a> DisplayProjection<'a> {
    pub(crate) fn new(catalog: &'a ModelMetadataCatalog) -> Self {
        Self {
            catalog,
            entries: BTreeMap::new(),
        }
    }

    fn prepare(&mut self, key: &str) {
        if !self.entries.contains_key(key) {
            self.entries
                .insert(key.to_owned(), self.catalog.model_presentation(key));
        }
    }

    pub(crate) fn model(&mut self, model: &str) -> &ModelPresentation<'a> {
        let key = order::normalize(model);
        self.prepare(&key);
        &self.entries[&key]
    }

    pub(crate) fn identity(&mut self, model: &str) -> (&ModelDisplayIdentity, Option<&str>) {
        let presentation = self.model(model);
        (
            &presentation.order_key(model).identity,
            presentation.protocol_group(),
        )
    }

    pub(crate) fn merge<I, S>(&mut self, models: I, saved_order: &[String]) -> Vec<String>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let models = crate::catalog::filter_map_model_ids(models, |model, key| {
            self.prepare(key);
            Some((model.to_owned(), key.to_owned()))
        });
        let models = models.into_iter().map(|(model, key)| {
            let order = self.entries[&key].order_key(&key);
            (model, key, order)
        });
        sort_and_merge_models(models, saved_order)
    }
}

pub(super) fn sort_model_entries<T, I: AsRef<str>, K: Borrow<order::ModelOrderKey>>(
    models: impl Iterator<Item = (T, I, K)>,
) -> Vec<(T, I, K)> {
    let mut keyed = models.collect::<Vec<_>>();
    keyed.sort_by(|(_, left_id, left), (_, right_id, right)| {
        left.borrow()
            .compare(right.borrow())
            .then_with(|| left_id.as_ref().cmp(right_id.as_ref()))
    });
    keyed
}

/// Use the same ordering for one-shot catalogs and cached member inventories.
/// Only the classification is shared across members; anchors are per inventory.
pub(super) fn sort_and_merge_models<K: Borrow<order::ModelOrderKey>>(
    models: impl Iterator<Item = (String, String, K)>,
    saved_order: &[String],
) -> Vec<String> {
    crate::catalog::merge_prepared_model_order(sort_model_entries(models), saved_order, |key| {
        Some(key.borrow().identity.provider.as_deref().unwrap_or("other"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check_anchors(
        catalog: &ModelMetadataCatalog,
        display: &mut DisplayProjection<'_>,
        ids: &[&str],
        anchors: &mut Vec<String>,
    ) {
        for inventory in [
            ids.to_vec(),
            vec![ids[1], ids[3]],
            vec![ids[4], ids[0], ids[2], ids[0], " "],
        ] {
            assert_eq!(
                display.merge(&inventory, anchors),
                catalog.merge_display_order(&inventory, anchors)
            );
            for id in inventory.into_iter().filter(|id| !id.trim().is_empty()) {
                assert_eq!(display.identity(id).0, &catalog.display_identity_for(id));
            }
        }
        for id in ids {
            if !anchors.iter().any(|anchor| anchor.as_str() == *id) {
                anchors.push((*id).into());
                check_anchors(catalog, display, ids, anchors);
                anchors.pop();
            }
        }
    }

    #[test]
    fn memoized_display_matches_uncached_order_for_every_saved_anchor_sequence() {
        let catalog = ModelMetadataCatalog::empty();
        let ids = [
            "gpt-5.4",
            "claude-sonnet-4.5",
            "gemini-2.5-pro",
            "unknown-a",
            "unknown-b",
        ];
        let mut display = DisplayProjection::new(&catalog);
        check_anchors(&catalog, &mut display, &ids, &mut Vec::new());
        assert_eq!(display.entries.len(), ids.len());
        let case_varied = [" GPT-5.4 ", "gpt-5.4", "UNKNOWN-A", "missing"];
        let saved = ["stale".into(), "unknown-a".into(), "GPT-5.4".into()];
        assert_eq!(
            display.merge(case_varied, &saved),
            catalog.merge_display_order(case_varied, &saved)
        );
        assert_eq!(display.entries.len(), ids.len() + 1);
    }

    #[test]
    fn display_memoization_is_scoped_to_one_immutable_catalog() {
        let first =
            ModelMetadataCatalog::from_models_dev_json(r#"{"vendor/model":{"family":"alpha"}}"#)
                .unwrap();
        let second =
            ModelMetadataCatalog::from_models_dev_json(r#"{"vendor/model":{"family":"beta"}}"#)
                .unwrap();
        let mut old = DisplayProjection::new(&first);
        let mut current = DisplayProjection::new(&second);
        assert_eq!(
            old.identity("vendor/model").0,
            &first.display_identity_for("vendor/model")
        );
        assert_eq!(
            current.identity("vendor/model").0,
            &second.display_identity_for("vendor/model")
        );
        assert_ne!(
            old.identity("vendor/model").0,
            current.identity("vendor/model").0
        );
    }

    #[test]
    fn display_lookup_keeps_qualified_records_and_only_reference_publishers() {
        let catalog = ModelMetadataCatalog::from_models_dev_json(
            r#"{
                "openai/gpt-shared":{"name":"OpenAI Shared","limit":{"input":1000}},
                "anthropic/gpt-shared":{"name":"Anthropic Shared","limit":{"input":2000}}
            }"#,
        )
        .unwrap();
        let mut display = DisplayProjection::new(&catalog);
        for (id, name, input, publisher) in [
            ("openai/gpt-shared", "OpenAI Shared", 1_000, "openai"),
            (" OPENAI/GPT-SHARED ", "OpenAI Shared", 1_000, "openai"),
            (
                "anthropic/gpt-shared",
                "Anthropic Shared",
                2_000,
                "anthropic",
            ),
        ] {
            let entry = display.model(id);
            assert_eq!(entry.reference.codex_display_name(id), name);
            assert_eq!(entry.reference.capabilities().input_limit, Some(input));
            assert_eq!(display.identity(id).1, Some(publisher));
        }
        assert_eq!(display.entries.len(), 2);
        let ambiguous = display.model("gpt-shared");
        assert!(ambiguous.reference.metadata.is_none());
        assert_eq!(ambiguous.display_provider(), None);
        assert_eq!(display.identity("gpt-shared").1, None);
        let (inferred, group) = display.identity("gpt-uncatalogued");
        assert_eq!(inferred.provider.as_deref(), Some("openai"));
        assert_eq!(group, None);
    }
}
