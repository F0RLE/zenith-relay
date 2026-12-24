//! Read-only, pre-login projection. Neither these declarations nor a successful
//! login are model evidence, pool membership or permission to dispatch.
use super::credential::CapacityScope;
use super::{Access, AccountConnectorDescriptor, Application, KeyEndpoint, Provider, rpc};
use crate::{ProtocolFeature, WireApi, quota::QuotaOrigin, sources::TextCacheContract};
use serde::Serialize;
use url::Url;

/// Registration requirements, not a projection of the process environment.
/// Never include a value, fingerprint, or even whether an override was set.
#[derive(Clone, Serialize)]
pub(in crate::providers) struct BackendSetting {
    name: &'static str,
    required_for: &'static str,
}

impl Provider {
    pub(in crate::providers) fn backend_settings(self) -> &'static [BackendSetting] {
        match self {
            Self::GoogleUltra => &[
                BackendSetting {
                    name: "RELAY_GOOGLE_ULTRA_CLIENT_SECRET",
                    required_for: "custom_client",
                },
                BackendSetting {
                    name: "RELAY_GOOGLE_ULTRA_CLIENT_VERSION",
                    required_for: "version_override",
                },
            ],
            Self::Antigravity => &[BackendSetting {
                name: "RELAY_ANTIGRAVITY_CLIENT_SECRET",
                required_for: "confidential_client",
            }],
            _ => &[],
        }
    }
}

#[derive(Serialize)]
pub struct ConnectorInfo {
    provider: Provider,
    display_name: &'static str,
    access: Access,
    method: AccountConnectorDescriptor,
    #[serde(skip_serializing_if = "Option::is_none")]
    grant_policy: Option<GrantPolicy>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    routes: Vec<NativeRoute>,
    /// Existing Desktop clients read this ordered list.
    #[serde(skip_serializing_if = "Option::is_none")]
    upstream: Option<&'static [WireApi]>,
}

#[derive(Serialize)]
struct GrantPolicy {
    capacity_scope: CapacityScope,
    refresh_supported: bool,
    model_discovery: ModelDiscovery,
    quota_reader: Option<QuotaOrigin>,
    route_scope: RouteScope,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum ModelDiscovery {
    Models,
    ProviderRpc,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum RouteScope {
    AllListed,
    OneApprovedEndpoint,
}

#[derive(Clone, Serialize)]
pub(in crate::providers) struct NativeRoute {
    wire_api: WireApi,
    transport: Transport,
    /// Hosted approval target, not a URL for a client to call.
    #[serde(skip_serializing_if = "Option::is_none")]
    endpoint: Option<String>,
    declared_features: &'static [ProtocolFeature],
    cache_input: CacheInput,
    continuation: ResumeMethod,
    #[serde(flatten)]
    delivery: Delivery,
}

/// Relay's native wire and the provider's actual request can differ.
#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
enum Transport {
    NativeHttp,
    CloudCode,
    ConnectRpc,
    InteractionsPerUserQuota,
}

// Unknown means unqualified; NotExposed describes this Relay path, not
// a claim that the provider itself cannot support the feature.
#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
enum CacheInput {
    Unknown,
    NotExposed,
    PromptCacheKey,
    ScopedPromptCacheKey,
    CacheControl,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
enum ResumeMethod {
    Unknown,
    NotExposed,
    MessageThread,
    LocalReplay,
    PreviousInteractionId,
    ContinuationToken,
}

#[derive(Clone, Serialize)]
struct Delivery {
    client_reference: &'static str,
    upstream_state: &'static str,
    history_delivery: &'static str,
    cache_evidence: &'static str,
}

impl ResumeMethod {
    fn delivery(self) -> Delivery {
        let (client_reference, upstream_state, history_delivery) = match self {
            Self::LocalReplay => ("previous_response_id", "not_used", "local_replay"),
            Self::MessageThread => ("message_thread", "owner_bound", "delta_when_bound"),
            Self::ContinuationToken => ("continuationToken", "owner_bound", "full_input"),
            Self::PreviousInteractionId => {
                ("previous_interaction_id", "owner_bound", "delta_when_bound")
            }
            Self::NotExposed => ("not_exposed", "not_used", "full_input"),
            Self::Unknown => ("unknown", "unknown", "unknown"),
        };
        Delivery {
            client_reference,
            upstream_state,
            history_delivery,
            cache_evidence: "reported_usage_only",
        }
    }
}

impl Application {
    pub fn connector_info(&self, host: Access) -> Option<ConnectorInfo> {
        let method = self.descriptor(host)?;
        let provider = self.provider;
        let mut info = ConnectorInfo {
            provider,
            display_name: provider.name(),
            access: self.access,
            method,
            grant_policy: None,
            routes: Vec::new(),
            upstream: None,
        };
        if self.access == Access::SignIn {
            return Some(info);
        }
        let route = provider.route()?;
        let hosted = host == Access::Hosted;
        let rpc = rpc::endpoint(provider, false).is_some();
        info.grant_policy = Some(GrantPolicy {
            capacity_scope: self.capacity_scope(),
            refresh_supported: provider.renewable(),
            model_discovery: if rpc {
                ModelDiscovery::ProviderRpc
            } else {
                ModelDiscovery::Models
            },
            quota_reader: route.connector.plan_counter(),
            route_scope: if hosted {
                RouteScope::OneApprovedEndpoint
            } else {
                RouteScope::AllListed
            },
        });
        info.upstream = (!hosted).then_some(route.upstream);
        info.routes = provider.native_routes(hosted, hosted);
        Some(info)
    }
}

impl Provider {
    /// Potential routes have no approval endpoint and confer no authority.
    pub(in crate::providers) fn native_routes(
        self,
        hosted: bool,
        actionable: bool,
    ) -> Vec<NativeRoute> {
        use ProtocolFeature::{FunctionTools, Streaming, Text};
        let transport = match self {
            Provider::Antigravity => Transport::CloudCode,
            Provider::Devin => Transport::ConnectRpc,
            Provider::GoogleUltra => Transport::InteractionsPerUserQuota,
            _ => Transport::NativeHttp,
        };
        let rpc = rpc::endpoint(self, false).is_some();
        let mut routes = Vec::new();
        for route in self.routes() {
            for &wire_api in route.upstream {
                let continuation = continuation(self, wire_api, hosted);
                routes.push(NativeRoute {
                    wire_api,
                    transport,
                    endpoint: if !hosted || !actionable {
                        None
                    } else if rpc {
                        self.hosted_endpoint_for(wire_api)
                    } else {
                        route.hosted_endpoint(wire_api)
                    },
                    declared_features: if hosted {
                        &[Text, Streaming]
                    } else {
                        &[Text, Streaming, FunctionTools]
                    },
                    cache_input: if rpc {
                        CacheInput::NotExposed
                    } else {
                        cache_input(route, wire_api, hosted)
                    },
                    continuation,
                    delivery: continuation.delivery(),
                });
            }
            // Alternate origins share the same wires. Only Hosted approval
            // needs to enumerate concrete targets rather than capabilities.
            if !hosted || !actionable {
                break;
            }
        }
        routes
    }
}

fn cache_input(route: &KeyEndpoint, wire: WireApi, hosted: bool) -> CacheInput {
    // Hosted Chat does not accept prompt_cache_key. Partner grants require
    // the default cache policy, even on direct Claude Messages.
    let suffix = match wire {
        WireApi::Responses => "responses",
        WireApi::ChatCompletions if !hosted => "chat/completions",
        WireApi::Messages if !hosted => "messages",
        _ => return CacheInput::NotExposed,
    };
    let Ok(url) = Url::parse(&format!("{}/{suffix}", route.base_url)) else {
        return CacheInput::Unknown;
    };
    if super::super::claude::is_messages_endpoint(&url) {
        CacheInput::CacheControl
    } else if TextCacheContract::for_endpoint(&url).is_some() {
        if hosted {
            CacheInput::ScopedPromptCacheKey
        } else {
            CacheInput::PromptCacheKey
        }
    } else {
        CacheInput::Unknown
    }
}

fn continuation(provider: Provider, wire: WireApi, hosted: bool) -> ResumeMethod {
    // Explicit owner-bound references only. A compatible wire, a cache key
    // or local replay is not proof that the issuer keeps conversation state.
    match (provider, wire, hosted) {
        (Provider::Claude, WireApi::Messages, _) => ResumeMethod::MessageThread,
        (Provider::Antigravity, WireApi::Gemini, _) => ResumeMethod::ContinuationToken,
        (Provider::GoogleUltra, WireApi::GeminiInteractions, _) => {
            ResumeMethod::PreviousInteractionId
        }
        (Provider::GrokBuild, WireApi::Responses, false) => ResumeMethod::LocalReplay,
        (_, WireApi::Responses | WireApi::Messages, false) => ResumeMethod::Unknown,
        _ => ResumeMethod::NotExposed,
    }
}
