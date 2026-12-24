import type { DefaultServiceTier, ToolPolicy } from "./common";
import type { AccountConnectorDescriptor } from "@shared/accounts/sign-in/accountSignInMethods";
import type { PoolSaleDiscounts } from "@shared/pricing/saleTypes";
import type { PricingMetadata } from "./pricing";
import type { SourceSummary } from "./source";
import type { AccountSummary } from "./account";
import type { ModelSummary } from "./model";
import type {
  CandidateRuntimeSnapshot,
  WakeHistory,
  WakeTask,
} from "./activity";
import type { PoolRotationView, PoolRoutingPolicy } from "./pool";

export type CodexMemoryStage = "extraction" | "consolidation";

export type ModelCatalogIdentity = Pick<ModelSummary, "catalogProvider" | "catalogFamily"> & {
  /** Resolved publisher for routing; the display provider may be an inferred label. */
  protocolGroup?: string | null;
  /** Position across complete member inventories, including saved rules and prices. */
  catalogOrder?: number | null;
};

export type RuntimeRoutingView = {
  routingOrder: CandidateRuntimeSnapshot[];
  poolRotation: PoolRotationView | null;
};

export type GatewayIssue = "portInUse" | "bind" | "credentials" | "prepare" | "settings" | "accountSync" | "listenerExited";

export type GatewayLifecycle =
  | { state: "stopped" | "starting" | "running" }
  | { state: "failed" | "degraded"; reason: GatewayIssue };

export type RuntimeSnapshot = {
  schemaVersion: number;
  weeklyCapacityRevision?: number;
  gateway: {
    toolPolicy?: ToolPolicy;
    poolRouting?: PoolRoutingPolicy;
    poolRotation?: PoolRotationView;
    running: boolean;
    lifecycle?: GatewayLifecycle;
    baseUrl: string;
    candidateCount: number;
    visibleModelIds: string[];
    maxRetryCandidates: number;
    defaultServiceTier: DefaultServiceTier;
    models?: ModelSummary[];
    /** Display metadata for the complete inventory, independent of routing rules. */
    modelCatalog?: Record<string, ModelCatalogIdentity>;
    accountSaleDiscounts?: PoolSaleDiscounts;
    commonProxyConfigured?: boolean;
    commonProxyAvailable?: boolean;
    commonProxyId?: string | null;
    accountProxyRequired?: boolean;
    quotaRequestTimeoutSeconds?: number;
    codexBackgroundTasksEnabled?: boolean;
    codexMemoryExtractionEnabled?: boolean;
    codexMemoryConsolidationEnabled?: boolean;
    codexWebsocketsEnabled?: boolean;
    chatgptRetryUntilAvailable?: boolean;
    codexTextModelsEnabled?: boolean;
    routingOrder?: CandidateRuntimeSnapshot[];
  };
  platform: string;
  capabilities: {
    features: string[];
    accountConnectors?: AccountConnectorDescriptor[];
  };
  sources: SourceSummary[];
  accounts: AccountSummary[];
  automations: WakeTask[];
  wakeHistory: WakeHistory[];
  warnings: string[];
  pricing?: PricingMetadata;
};
