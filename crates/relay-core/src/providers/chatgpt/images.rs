use super::{AccountTransport, OAuthClientKind};
use crate::{ModelRegistry, RuntimeCandidate};

/// Native Codex Images routes supported by Relay, not account entitlement evidence.
/// Keep the default first; explicit model selections are never substituted.
pub const CODEX_IMAGE_MODELS: &[&str] = &[
    "gpt-image-2.6-sunburst",
    "gpt-image-2.6-flare",
    "gpt-image-2.5-sunburst",
    "gpt-image-2.5-flare",
];

/// Default for an Images request that omits its model.
pub const IMAGE_API_MODEL: &str = CODEX_IMAGE_MODELS[0];

/// Re-enable only after the upstream Excel/BPS image service is verified.
/// The adapter remains implemented; this switch controls catalog and dispatch.
pub const BPS_IMAGES_ENABLED: bool = cfg!(feature = "experimental-bps-images");

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ImageGenerationRestriction {
    ProviderFreePlan,
    ProviderUnavailable,
}

pub fn account_image_restriction(
    kind: OAuthClientKind,
    plan_type: Option<&str>,
) -> Option<ImageGenerationRestriction> {
    kind.transport().image_restriction(plan_type)
}

/// Provider restriction for the native Codex image route. Unknown plans do not
/// imply Free, and this does not restrict text or another client's transport.
pub fn account_images_available(kind: OAuthClientKind, plan_type: Option<&str>) -> bool {
    kind.transport().images_available(plan_type)
}

/// Advertised account image IDs, not an allowlist or account entitlement proof.
pub fn account_image_models(kind: OAuthClientKind) -> impl Iterator<Item = &'static str> {
    kind.transport().image_models()
}

impl AccountTransport {
    pub(crate) fn image_restriction(
        self,
        plan_type: Option<&str>,
    ) -> Option<ImageGenerationRestriction> {
        match self {
            Self::ExcelBasisPoints if !BPS_IMAGES_ENABLED => {
                Some(ImageGenerationRestriction::ProviderUnavailable)
            }
            Self::NativeResponses => crate::quota::Subscription {
                plan_type: plan_type.map(str::to_owned),
                ..Default::default()
            }
            .is_free_plan()
            .then_some(ImageGenerationRestriction::ProviderFreePlan),
            _ => None,
        }
    }

    fn supports_images(self) -> bool {
        self == Self::NativeResponses || (self == Self::ExcelBasisPoints && BPS_IMAGES_ENABLED)
    }

    pub(crate) fn images_available(self, plan_type: Option<&str>) -> bool {
        self.supports_images() && self.image_restriction(plan_type).is_none()
    }

    fn image_models(self) -> impl Iterator<Item = &'static str> {
        CODEX_IMAGE_MODELS
            .iter()
            .copied()
            .filter(move |_| self.supports_images())
            .chain((self == Self::ExcelBasisPoints && BPS_IMAGES_ENABLED).then_some("gpt-image-2"))
    }
}

/// Account model inventory projected through the local text and image policy.
/// Candidate health, key scope and access evidence are checked separately.
pub struct AccountPoolCatalog<'a> {
    configured_models: &'a [String],
    transport: AccountTransport,
    pub(crate) images_only: bool,
    pub(crate) native_images: bool,
}

impl<'a> AccountPoolCatalog<'a> {
    pub fn new(
        configured_models: &'a [String],
        kind: OAuthClientKind,
        plan_type: Option<&str>,
        codex_text_models_enabled: bool,
    ) -> Self {
        Self::for_transport(
            configured_models,
            kind.transport(),
            plan_type,
            codex_text_models_enabled,
        )
    }

    pub(crate) fn for_transport(
        configured_models: &'a [String],
        transport: AccountTransport,
        plan_type: Option<&str>,
        codex_text_models_enabled: bool,
    ) -> Self {
        Self {
            configured_models,
            transport,
            images_only: transport == AccountTransport::NativeResponses
                && !codex_text_models_enabled,
            native_images: transport.images_available(plan_type),
        }
    }

    pub fn model_ids(&self) -> impl Iterator<Item = &'a str> + use<'a> {
        let configured = if self.images_only {
            &[]
        } else {
            self.configured_models
        };
        let exclude_images = matches!(
            self.transport,
            AccountTransport::NativeResponses | AccountTransport::ExcelBasisPoints
        ) && !self.native_images;
        let native_images = self.native_images;
        let native = self
            .transport
            .image_models()
            .filter(move |image| {
                native_images
                    && !configured
                        .iter()
                        .any(|model| model.eq_ignore_ascii_case(image))
            })
            .map(|image| -> &'a str { image });
        configured
            .iter()
            .map(String::as_str)
            .filter(move |model| !exclude_images || !is_image_model_id(model))
            .chain(native)
    }

    /// Publish scheduling and discovery from the same account inventory.
    pub(crate) fn publish(&self, candidate: &mut RuntimeCandidate, registry: &mut ModelRegistry) {
        let models = self.model_ids().collect::<Vec<_>>();
        candidate.models = models.iter().copied().map(str::to_owned).collect();
        candidate.native_images = self.native_images;
        registry.replace(candidate.id.as_str(), models);
    }
}

pub fn is_image_model_id(model: &str) -> bool {
    let model_id = crate::model_id_key(model);
    model_id.starts_with("gpt-image-") || model_id.starts_with("dall-e-")
}
