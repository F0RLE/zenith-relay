use crate::accounting::Rate;
use serde::Deserialize;
use std::collections::BTreeMap;
use zenith_relay_core::is_hosted_model_id;

#[derive(Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PublicPricing {
    #[serde(default)]
    pub(crate) enabled: bool,
    #[serde(default)]
    pub(crate) official: BTreeMap<String, ReferencePrice>,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReferencePrice {
    pub(crate) input: Rate,
    pub(crate) output: Rate,
    pub(crate) cached: Option<Rate>,
    pub(crate) source: String,
    pub(crate) expires_at_s: u64,
}

impl PublicPricing {
    pub(crate) fn reference(&self, model: &str, now_s: u64) -> Option<&ReferencePrice> {
        self.official.get(model).filter(|p| now_s < p.expires_at_s)
    }

    pub(super) fn validate(&mut self) -> Result<(), &'static str> {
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
