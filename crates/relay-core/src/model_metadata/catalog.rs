use super::{
    MAX_MODELS_DEV_JSON_BYTES, ModelCapabilities, ModelMetadata, ModelMetadataCatalog,
    ModelMetadataError, RouteCapabilityProjection,
    display_projection::{ModelPresentation, sort_and_merge_models},
    order, parsing,
    provenance::{OriginFormat, SourceRevisions},
    reference,
};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

/// The exact reference lookup, independent of presentation and route evidence.
#[derive(Clone, Copy, Default)]
pub(crate) struct ModelReference<'a> {
    pub(crate) metadata: Option<&'a ModelMetadata>,
}

impl ModelReference<'_> {
    pub(crate) fn codex_display_name(self, model: &str) -> String {
        self.metadata
            .and_then(|metadata| metadata.name.as_deref())
            .map(str::trim)
            .filter(|display_name| {
                !display_name.is_empty() && !display_name.chars().any(char::is_control)
            })
            .map(|name| crate::catalog::codex_picker_title(model, name))
            .unwrap_or_else(|| crate::codex_model_display_name(model))
    }

    pub(crate) fn capabilities(self) -> ModelCapabilities {
        self.metadata
            .map(|metadata| metadata.capabilities.clone().with_defaults())
            .unwrap_or_else(ModelCapabilities::unknown_model)
    }

    pub(super) fn order_key(self, model: &str, provider: Option<String>) -> order::ModelOrderKey {
        let metadata = self.metadata;
        order::ModelOrderKey::new(
            metadata
                .and_then(|metadata| metadata.canonical_model_id.as_deref())
                .unwrap_or(model),
            provider,
            metadata.and_then(|metadata| metadata.family.as_deref()),
            metadata.and_then(|metadata| metadata.name.as_deref()),
            metadata.and_then(|metadata| metadata.release_date.as_deref()),
        )
    }

    fn apply_codex_route_metadata(
        self,
        model: &str,
        route: Option<&crate::ModelEndpointCapability>,
        projection: &RouteCapabilityProjection,
        catalog_entry: &mut Value,
    ) {
        projection.capabilities.apply_to_codex(catalog_entry);
        if projection.is_unsupported(crate::ProtocolFeature::Images)
            && let Some(modalities) = catalog_entry
                .get_mut("input_modalities")
                .and_then(Value::as_array_mut)
        {
            modalities.retain(|modality| modality.as_str() != Some("image"));
        }
        let allowed = route.and_then(|route| route.service_tiers.as_deref());
        let tiers = self
            .service_tiers(model)
            .into_iter()
            .filter(|tier| {
                *tier == crate::DefaultServiceTier::Standard
                    || allowed.is_none_or(|allowed| allowed.contains(tier))
            })
            .collect::<Vec<_>>();
        crate::catalog::set_codex_service_tiers(catalog_entry, &tiers);
    }

    fn service_tiers(self, model: &str) -> Vec<crate::DefaultServiceTier> {
        crate::catalog::model_service_tiers(
            model,
            self.metadata
                .map(|metadata| metadata.capabilities.service_tiers.as_slice())
                .unwrap_or_default(),
        )
    }
}

impl ModelMetadataCatalog {
    pub(crate) fn model_reference(&self, model: &str) -> ModelReference<'_> {
        ModelReference {
            metadata: self.resolve(model),
        }
    }

    /// Presentation only; the route ID and native transport stay unchanged.
    pub fn codex_display_name(&self, model: &str) -> String {
        self.model_reference(model).codex_display_name(model)
    }

    pub fn reasoning_levels_for(&self, model: &str) -> Vec<String> {
        let capabilities = self.capabilities_for(model);
        crate::canonicalize_reasoning_levels(capabilities.reasoning_effort_levels)
    }

    /// Exact model reference with Relay defaults, independent of source claims.
    pub fn capabilities_for(&self, model: &str) -> ModelCapabilities {
        self.model_reference(model).capabilities()
    }

    pub fn apply_codex_capabilities(&self, model: &str, catalog_entry: &mut Value) {
        self.apply_codex_capabilities_for_route(model, None, catalog_entry);
    }

    /// Project a selected endpoint without changing the shared model reference.
    pub fn apply_codex_capabilities_for_route(
        &self,
        model: &str,
        route: Option<&crate::ModelEndpointCapability>,
        catalog_entry: &mut Value,
    ) {
        let reference = self.model_reference(model);
        let projection = reference.capabilities().project_route(route);
        reference.apply_codex_route_metadata(model, route, &projection, catalog_entry);
    }

    /// Project a direct API card and return the same route's limits.
    pub fn project_direct_codex_route(
        &self,
        model: &str,
        route: Option<&crate::ModelEndpointCapability>,
        catalog_entry: &mut Value,
    ) -> Option<crate::ModelTokenLimits> {
        let reference = self.model_reference(model);
        let projection = reference.capabilities().project_route(route);
        let capabilities = &projection.capabilities;
        if capabilities.streaming == Some(false) {
            return None;
        }
        catalog_entry["display_name"] = Value::String(reference.codex_display_name(model));
        reference.apply_codex_route_metadata(model, route, &projection, catalog_entry);
        crate::publish_routed_codex_context(catalog_entry, capabilities.context_limit);
        Some(capabilities.token_limits())
    }

    pub fn empty() -> Self {
        Self {
            revision: None,
            fetched_at_ms: None,
            stale: false,
            sources: BTreeMap::new(),
            quality: Default::default(),
            entries: BTreeMap::new().into(),
            leaf_matches: BTreeMap::new().into(),
            ambiguous_leaves: BTreeSet::new().into(),
            alias_matches: BTreeMap::new().into(),
            family_providers: BTreeMap::new().into(),
        }
    }

    pub fn from_models_dev_json(models_dev_json: &str) -> Result<Self, ModelMetadataError> {
        let input = models_dev_json.as_bytes();
        let catalog_payload =
            crate::bounded_json::from_slice_with_limit::<_, MAX_MODELS_DEV_JSON_BYTES>(input)
                .map_err(|_| ModelMetadataError::InvalidCatalog)?;
        Self::build(
            catalog_payload,
            None,
            &SourceRevisions::new(),
            OriginFormat::Expanded,
        )
    }

    pub(super) fn from_metadata_payload(
        metadata_payload: Value,
        revision: Option<String>,
        revisions: &SourceRevisions<'_>,
    ) -> Result<Self, ModelMetadataError> {
        Self::build(metadata_payload, revision, revisions, OriginFormat::Merged)
    }

    fn build(
        metadata_payload: Value,
        revision: Option<String>,
        revisions: &SourceRevisions<'_>,
        origin_format: OriginFormat,
    ) -> Result<Self, ModelMetadataError> {
        let metadata_records = parsing::into_metadata_records(metadata_payload)?;
        let mut metadata_entries = BTreeMap::new();
        let mut leaf_matches = BTreeMap::new();
        let mut ambiguous_leaves = BTreeSet::new();
        let mut leaf_priorities = BTreeMap::new();
        let mut family_providers = BTreeMap::<String, Option<String>>::new();

        for (source_id, metadata_record) in metadata_records {
            let normalized_model_id = order::normalize(&source_id);
            let priority = reference::identity_priority(&metadata_record);
            let Some(mut metadata) =
                parsing::parse_metadata(source_id, &metadata_record, revisions, origin_format)
            else {
                continue;
            };
            drop(metadata_record);
            super::protocol_policy::apply(&mut metadata);
            metadata.field_provenance.shrink_to_fit();
            let leaf = order::model_leaf(&normalized_model_id).to_string();
            // Only the primary identity catalog can establish the owner of a
            // family. Hosting records may supply a canonical ID for their own
            // model, but must not redefine a whole family's manufacturer.
            if priority == 0
                && let (Some(family), Some(provider)) = (
                    metadata.family.as_deref().map(order::normalize),
                    metadata
                        .canonical_model_id
                        .as_deref()
                        .and_then(order::canonical_namespace)
                        .or_else(|| order::provider_key(&metadata.provider)),
                )
            {
                family_providers
                    .entry(family)
                    .and_modify(|existing| {
                        if existing.as_ref() != Some(&provider) {
                            *existing = None;
                        }
                    })
                    .or_insert(Some(provider));
            }
            let subscription_only = subscription_namespace(&metadata.provider);
            metadata_entries.insert(normalized_model_id.clone(), metadata);
            if subscription_only {
                // A newly listed subscription-only slug cannot become the
                // generic API reference while its canonical record is missing.
                continue;
            }

            // Supplemental hosting catalogs must not make a canonical model
            // lose its unqualified identity. Equal-priority conflicts remain
            // ambiguous unless their semantic metadata is equivalent; exact
            // qualified IDs always resolve independently.
            match leaf_priorities.get(&leaf) {
                Some(previous_priority) if *previous_priority < priority => continue,
                Some(previous_priority) if *previous_priority == priority => {}
                _ => {
                    leaf_priorities.insert(leaf.clone(), priority);
                    ambiguous_leaves.remove(&leaf);
                    leaf_matches.insert(leaf, normalized_model_id);
                    continue;
                }
            }
            if ambiguous_leaves.contains(&leaf) {
                continue;
            }
            if let Some(previous_model_id) =
                leaf_matches.insert(leaf.clone(), normalized_model_id.clone())
                && previous_model_id != normalized_model_id
            {
                // Share metadata only when descriptive identity and every
                // semantic field agree. The reference source ID is kept
                // for identity/provenance, but is not a semantic
                // capability field. Exact provider IDs remain separate;
                // this never merges routes or participant inventories.
                let current_metadata = &metadata_entries[&normalized_model_id];
                if current_metadata.name.is_some()
                    && (current_metadata.family.is_some()
                        || current_metadata.release_date.is_some())
                    && equivalent_reference_metadata(
                        &metadata_entries[&previous_model_id],
                        current_metadata,
                    )
                {
                    leaf_matches.insert(leaf, previous_model_id);
                } else {
                    leaf_matches.remove(&leaf);
                    ambiguous_leaves.insert(leaf);
                }
            }
        }

        if metadata_entries.is_empty() {
            return Err(ModelMetadataError::InvalidCatalog);
        }

        let mut alias_matches = BTreeMap::<String, Option<String>>::new();
        for (id, metadata) in &metadata_entries {
            for alias in &metadata.aliases {
                let alias = order::normalize(alias);
                let scoped = reference::provider_scoped_id(&metadata.provider, &alias);
                let leaf = (!subscription_namespace(&metadata.provider)
                    && scoped.matches('/').count() == 1)
                    .then(|| order::model_leaf(&alias).to_string());
                for key in std::iter::once(scoped).chain(leaf) {
                    alias_matches
                        .entry(key)
                        .and_modify(|owner| {
                            if owner.as_ref() != Some(id) {
                                *owner = None;
                            }
                        })
                        .or_insert_with(|| Some(id.clone()));
                }
            }
        }

        let quality = super::CatalogQuality::measure(metadata_entries.values());
        Ok(Self {
            revision,
            fetched_at_ms: None,
            stale: false,
            sources: BTreeMap::new(),
            quality: quality.into(),
            entries: metadata_entries.into(),
            leaf_matches: leaf_matches.into(),
            ambiguous_leaves: ambiguous_leaves.into(),
            alias_matches: alias_matches.into(),
            family_providers: family_providers.into(),
        })
    }

    /// Resolve exact catalog IDs first. An unqualified or Relay-qualified ID
    /// may use its leaf only when that leaf identifies one catalog record.
    pub fn resolve(&self, model: &str) -> Option<&ModelMetadata> {
        self.resolve_normalized(&order::normalize(model))
    }

    fn resolve_normalized(&self, normalized_model_id: &str) -> Option<&ModelMetadata> {
        if let Some(metadata) = self.entries.get(normalized_model_id) {
            return Some(metadata);
        }
        let key = normalized_model_id
            .strip_prefix("relay/")
            .unwrap_or(normalized_model_id);
        if let Some(metadata) = self.entries.get(key) {
            return Some(metadata);
        }
        if let Some((provider, suffix)) = key.split_once('/') {
            // A miss in a named namespace is not a request for another host's
            // limits, protocol preferences or supported reasoning controls.
            if let Some(owner) = self.alias_matches.get(key) {
                return owner.as_ref().and_then(|id| self.entries.get(id));
            }
            // Permit registered punctuation spellings (x-ai -> xai), not
            // display group aliases such as a publisher's cloud products.
            let canonical = order::provider_key(provider)?;
            return (canonical != provider && provider.replace(['-', '_'], "") == canonical)
                .then(|| self.entries.get(&format!("{canonical}/{suffix}")))
                .flatten();
        }
        let leaf = key;
        if self.ambiguous_leaves.contains(leaf) {
            return None;
        }
        self.leaf_matches
            .get(leaf)
            .and_then(|model_id| self.entries.get(model_id))
            .or_else(|| {
                self.alias_matches
                    .get(leaf)
                    .and_then(Option::as_ref)
                    .and_then(|id| self.entries.get(id))
            })
    }

    /// Routing groups use a resolved publisher, never the display name heuristic.
    pub fn protocol_group_for(&self, model: &str) -> Option<String> {
        self.resolved_provider(self.resolve(model)?)
    }

    /// For display only, infer publishers for unresolved, unambiguous IDs.
    pub(super) fn model_presentation(&self, key: &str) -> ModelPresentation<'_> {
        let reference = ModelReference {
            metadata: self.resolve_normalized(key),
        };
        let (provider, from_reference) = if let Some(metadata) = reference.metadata {
            (self.resolved_provider(metadata), true)
        } else if self.ambiguous_leaves.contains(order::model_leaf(key)) {
            (None, false)
        } else {
            (order::inferred_provider(key), false)
        };
        ModelPresentation::new(reference, provider, from_reference)
    }

    /// Publisher identity from reference records and unambiguous registered
    /// names only. Do not apply the Desktop presentation fallback to Hosted.
    pub fn reference_publishers(&self) -> BTreeMap<String, String> {
        self.entries
            .keys()
            .chain(self.leaf_matches.keys())
            .chain(
                self.alias_matches
                    .iter()
                    .filter_map(|(id, entry)| entry.as_ref().map(|_| id)),
            )
            .filter_map(|id| Some((id.clone(), self.resolved_provider(self.resolve(id)?)?)))
            .collect()
    }

    pub(super) fn resolved_provider(&self, metadata: &ModelMetadata) -> Option<String> {
        metadata
            .canonical_model_id
            .as_deref()
            .and_then(order::canonical_namespace)
            .or_else(|| {
                metadata.family.as_deref().and_then(|family| {
                    self.family_providers
                        .get(&order::normalize(family))
                        .cloned()
                        .flatten()
                })
            })
            .or_else(|| {
                let normalized_id = order::normalize(&metadata.source_model_id);
                let reference_id = self.leaf_matches.get(order::model_leaf(&normalized_id))?;
                let reference = self.entries.get(reference_id)?;
                reference
                    .canonical_model_id
                    .as_deref()
                    .and_then(order::canonical_namespace)
                    .or_else(|| order::provider_key(&reference.provider))
            })
            .or_else(|| order::provider_key(&metadata.provider))
    }

    /// Prefer the manufacturer's native API for known model groups.
    /// Exact source endpoint declarations take precedence over group preference;
    /// endpoint support requires separate evidence.
    ///
    /// The group comes from the validated reference record: the canonical
    /// model ID's namespace first, then a first-party namespace, then the
    /// family. A hosting namespace alone never decides it. Unknown or
    /// ambiguous models return `None` so callers keep their other evidence.
    pub fn preferred_protocol_for(&self, model: &str) -> Option<crate::WireApi> {
        self.protocol_preferences_for(model).first().copied()
    }

    /// Select the provider contract before adapting the client's protocol.
    /// Only validated manufacturer/family identity supplies this requirement;
    /// an arbitrary model name or reseller namespace cannot establish it.
    pub fn native_protocol_for(&self, model: &str) -> Option<crate::WireApi> {
        self.resolve(model)
            .and_then(super::protocol_policy::native_protocol)
    }

    pub fn protocol_preferences_for(&self, model: &str) -> Vec<crate::WireApi> {
        self.resolve(model)
            .map(|metadata| metadata.protocol_preferences.clone())
            .unwrap_or_default()
    }

    pub fn reasoning_effort_levels(&self, model: &str) -> Option<Vec<String>> {
        self.resolve(model)
            .map(|metadata| metadata.capabilities.reasoning_effort_levels.clone())
    }

    pub fn display_identity_for(&self, model: &str) -> super::ModelDisplayIdentity {
        let key = order::normalize(model);
        self.model_presentation(&key).into_order_key(&key).identity
    }

    /// Apply Relay's shared provider/family/class policy and descending
    /// numeric versions. The original route IDs and inventory stay intact.
    pub fn order_model_ids<I, S>(&self, models: I) -> Vec<String>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        self.merge_display_order(models, &[])
    }

    /// Preserve the relative order explicitly saved by the user. Newly
    /// discovered models are inserted at their provider-block position around
    /// those anchors instead of resetting the complete list.
    pub fn merge_display_order<I, S>(&self, models: I, saved_order: &[String]) -> Vec<String>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let models = crate::catalog::filter_map_model_ids(models, |model, key| {
            let order = self.model_presentation(key).into_order_key(key);
            Some((model.to_owned(), key.to_owned(), order))
        });
        sort_and_merge_models(models.into_iter(), saved_order)
    }
}

pub(super) fn subscription_namespace(provider: &str) -> bool {
    matches!(
        provider,
        "openai-codex" | "openai-chatgpt" | "google-ai-plan"
    )
}

/// Compare catalog semantics while keeping source identity and provenance
/// independent from the metadata used to resolve an unqualified display name.
/// Canonical identity remains part of the comparison: two aliases are
/// equivalent only when they point at the same canonical model (or both omit
/// that relation).
fn equivalent_reference_metadata(left: &ModelMetadata, right: &ModelMetadata) -> bool {
    let ModelMetadata {
        source_model_id: _,
        provider: _,
        field_provenance: _,
        aliases: _,
        canonical_model_id,
        protocol_preferences,
        family,
        name,
        release_date,
        last_updated,
        status,
        knowledge,
        details,
        capabilities,
    } = left;
    canonical_model_id == &right.canonical_model_id
        && protocol_preferences == &right.protocol_preferences
        && family == &right.family
        && name == &right.name
        && release_date == &right.release_date
        && last_updated == &right.last_updated
        && status == &right.status
        && knowledge == &right.knowledge
        && details == &right.details
        && capabilities == &right.capabilities
}
