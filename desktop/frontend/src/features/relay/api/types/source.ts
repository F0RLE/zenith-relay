import type { DefaultServiceTier, OperationalStatus } from "./common";
import type { ApiEquivalentSummary, ApiModelPriceOverride, ResolvedModelPrice } from "./pricing";
import type { ProtocolBindingSource, SourceWireApi } from "../../../../../../../shared/frontend/sourceProtocolBindings";
import type { SourceObservations } from "../../../../../../../shared/frontend/sourceStats";

export type { CacheWriteTtl, MessagesReasoningMode, SourceAdapter, SourceProtocolBinding, SourceWireApi } from "../../../../../../../shared/frontend/sourceProtocolBindings";
export type { RefreshStatus, SourceStats, SourceStatsAmount, SourceStatsStatus } from "../../../../../../../shared/frontend/sourceStats";

export type ConnectionProbeObservation = {
  status: "responded" | "timeout" | "unavailable";
  elapsedMs: number;
  httpStatus: number | null;
  httpVersion: string | null;
  websocketUpgraded: boolean | null;
};

export type SourceConnectionDiagnostics = {
  wireApi: SourceWireApi;
  http: ConnectionProbeObservation;
  websocket: ConnectionProbeObservation | null;
};

export type CapabilityStatus = "declared" | "confirmed" | "unsupported" | "unknown";
export type CapabilityOrigin = "catalog" | "service_profile" | "endpoint_url" | "manual" | "generation_probe";
export type ProtocolFeature = "text" | "streaming" | "images" | "function_tools" | "tool_choice" | "structured_output" | "reasoning" | "interleaved_system" | "message_threads";
export type ModelEndpointCapability = {
  modelId: string;
  upstreamWireApi: SourceWireApi;
  status: CapabilityStatus;
  origin: CapabilityOrigin;
  checkedAtMs: number;
  features: Partial<Record<ProtocolFeature, CapabilityStatus>>;
  reasoningEfforts: string[];
  serviceTiers?: DefaultServiceTier[] | null;
};
export type SourceProtocolConfig = {
  revision: number;
  capabilities: ModelEndpointCapability[];
  endpointHint?: SourceWireApi | null;
};

export type SourceCatalogRefresh = {
  sourceId: string;
  status: "complete" | "partial" | "failed" | "manual";
  addedModels: number;
  removedModels: number;
};

export type SourceSummary = ProtocolBindingSource & SourceObservations & {
  id: string;
  name: string;
  enabled: boolean;
  inPool: boolean;
  draining: boolean;
  operationalStatus: OperationalStatus;
  baseUrl: string;
  pricingProvider?: string | null;
  officialProviderFamily?: string | null;
  /** Stored proxy used for every request of this source; the URL stays in the proxy pool. */
  proxyId?: string | null;
  protocolConfig?: SourceProtocolConfig;
  allowedModels: string[];
  excludedModels: string[];
  priority: number;
  weight: number;
  recoveryDelaySeconds: number;
  modelPriceOverrides?: Record<string, ApiModelPriceOverride>;
  detectedModelPrices?: Record<string, ApiModelPriceOverride>;
  /** This source's resolver output. Never substitute a different pool member. */
  resolvedModelPrices?: Record<string, ResolvedModelPrice>;
  apiEquivalent: ApiEquivalentSummary;
  secretAvailable: boolean;
  lastErrorCode: string | null;
  /** Non-secret revision of cached provider observations. */
  refreshRevision?: number | null;
};
