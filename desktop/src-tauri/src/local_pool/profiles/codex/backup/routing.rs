use super::super::{
    DocumentMut, restore_root_string, root_chatgpt_base_url, root_model, root_model_provider,
    root_openai_base_url, root_review_model,
};
use serde::{Deserialize, Serialize};

/// Shared fields are flattened into both v1 backup formats.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::local_pool::profiles::codex) struct RoutingBackup {
    previous_model_provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    previous_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    previous_review_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    previous_chatgpt_base_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    previous_openai_base_url: Option<String>,
}

impl RoutingBackup {
    pub(in crate::local_pool::profiles::codex) fn capture(document: Option<&DocumentMut>) -> Self {
        let mut backup = Self::default();
        if let Some(document) = document {
            backup.fill_missing_config(document);
        }
        backup
    }

    pub(in crate::local_pool::profiles::codex) fn fill_missing_config(
        &mut self,
        document: &DocumentMut,
    ) {
        if self.previous_model_provider.is_none() {
            self.previous_model_provider = root_model_provider(document);
        }
        self.fill_missing_overrides(document);
    }

    pub(in crate::local_pool::profiles::codex) fn fill_missing_overrides(
        &mut self,
        document: &DocumentMut,
    ) {
        if self.previous_model.is_none() {
            self.previous_model = root_model(document);
        }
        if self.previous_review_model.is_none() {
            self.previous_review_model = root_review_model(document);
        }
        if self.previous_chatgpt_base_url.is_none() {
            self.previous_chatgpt_base_url = root_chatgpt_base_url(document);
        }
        if self.previous_openai_base_url.is_none() {
            self.previous_openai_base_url = root_openai_base_url(document);
        }
    }

    pub(in crate::local_pool::profiles::codex) fn matches_provider(
        &self,
        document: &DocumentMut,
    ) -> bool {
        root_model_provider(document) == self.previous_model_provider
    }

    pub(in crate::local_pool::profiles::codex) fn restore(
        &self,
        document: &mut DocumentMut,
        previous_model_catalog: Option<&str>,
    ) {
        for (key, value) in [
            ("model_provider", self.previous_model_provider.as_deref()),
            ("model_catalog_json", previous_model_catalog),
            ("model", self.previous_model.as_deref()),
            ("review_model", self.previous_review_model.as_deref()),
            (
                "chatgpt_base_url",
                self.previous_chatgpt_base_url.as_deref(),
            ),
            ("openai_base_url", self.previous_openai_base_url.as_deref()),
        ] {
            restore_root_string(document, key, value);
        }
    }
}
