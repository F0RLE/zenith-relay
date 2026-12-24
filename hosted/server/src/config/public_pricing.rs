use crate::accounting::Rate;
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use zenith_relay_core::is_hosted_model_id;

#[derive(Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PublicPricing {
    #[serde(default)]
    pub(crate) enabled: bool,
    #[serde(default)]
    pub(crate) official: BTreeMap<String, ReferencePrice>,
    // Existing installations may explicitly limit disclosure, including to no models.
    pub(crate) status_models: Option<Vec<String>>,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReferencePrice {
    pub(crate) input: Rate,
    pub(crate) output: Rate,
    pub(crate) cached: Option<Rate>,
    #[serde(default)]
    pub(crate) bands: Vec<ReferenceBand>,
    pub(crate) source: String,
    pub(crate) expires_at_s: u64,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReferenceBand {
    pub(crate) after: u64,
    pub(crate) input: Rate,
    pub(crate) output: Rate,
}

impl PublicPricing {
    pub(crate) fn publishes_status(&self) -> bool {
        self.status_models
            .as_ref()
            .map_or(self.enabled, |models| !models.is_empty())
    }

    pub(crate) fn reference(&self, model: &str, now_s: u64) -> Option<&ReferencePrice> {
        self.official.get(model).filter(|p| now_s < p.expires_at_s)
    }

    pub(super) fn validate(&mut self) -> Result<(), &'static str> {
        if let Some(models) = &self.status_models {
            let mut seen = BTreeSet::new();
            if models.len() > 64
                || !models
                    .iter()
                    .all(|model| is_hosted_model_id(model) && seen.insert(model))
            {
                return Err("invalid public status model list");
            }
        }
        if self.official.len() > 128 {
            return Err("too many public price comparisons");
        }
        for (model, reference) in &mut self.official {
            if !is_hosted_model_id(model)
                || !reference.input.fits_text_catalog()
                || !reference.output.fits_text_catalog()
                || reference
                    .cached
                    .is_some_and(|rate| !rate.fits_text_catalog())
                || reference.bands.len() > 8
                || reference
                    .bands
                    .windows(2)
                    .any(|pair| pair[0].after >= pair[1].after)
                || reference.bands.iter().any(|band| {
                    !(1..=4_259_840).contains(&band.after)
                        || !band.input.fits_text_catalog()
                        || !band.output.fits_text_catalog()
                })
                || !(1..=253402300799).contains(&reference.expires_at_s)
            {
                return Err("invalid public price comparison");
            }
            reference.source = super::public_https_url(&reference.source)
                .ok_or("price comparison sources must be public HTTPS URLs without credentials or parameters")?;
        }
        Ok(())
    }
}
