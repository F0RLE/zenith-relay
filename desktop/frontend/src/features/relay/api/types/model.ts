import type { DefaultServiceTier } from "./common";
import type { TokenPrice } from "./pricing";
import type {
  CapabilityStatus,
  ProtocolFeature,
  SourceWireApi,
} from "./source";

export type ModelContextPolicy =
  | { mode: "short" }
  | { mode: "extended" }
  | { mode: "custom"; tokens: number };

export type ModelContextLimits = {
  shortTokens: number | null;
  extendedTokens: number | null;
  maximumTokens: number | null;
  customMinTokens: number;
  customMaxTokens: number;
};

export type ProfileMethod = "effort" | "toggle" | "budget_tokens" | "adaptive";
export type ProfileFeature = "webSearch" | "toolSearch" | "functions" | "parallel" | "images" | "structured";
export type RouteProfile = Partial<Record<ProfileFeature, boolean | null>> & {
  reference?: string | null;
  budgetTokens?: number | null;
  reasoning?: ProfileMethod | null;
  levels?: string[] | null;
  budgets: Record<string, number>;
};
export type ModelProfile = {
  publisher: string | null;
  api: RouteProfile;
  sources: Record<string, RouteProfile>;
  subscriptions: Record<string, RouteProfile>;
};
export type BudgetOptions = Record<"messages" | "gemini", {
  min: number; max: number | null; default: number | null;
} | null>;
export type ProfileScope = { value: string; label: string; wire?: keyof BudgetOptions | null; max?: number | null };
export type ReferenceChoice = {
  id: string;
  name: string | null;
  publisher: string;
  levels: string[];
  budget: BudgetOptions;
};

export type ModelSummary = {
  id: string;
  /** Derived from the current pool inventory, including binding-only models. */
  hasApiSource?: boolean;
  protocolRoutes?: {
    clientWireApi: SourceWireApi;
    upstreamWireApi: SourceWireApi;
    features: Partial<Record<ProtocolFeature, CapabilityStatus>>;
    reasoningEfforts: string[];
    tokenLimits?: {
      context?: number | null;
      input?: number | null;
      output?: number | null;
    };
  }[];
  enabled: boolean;
  memberCount: number;
  codexVisible: boolean;
  codexDisplayName: string;
  catalogProvider?: string | null;
  catalogSourceModelId?: string | null;
  catalogCanonicalModelId?: string | null;
  catalogFamily?: string | null;
  catalogName?: string | null;
  catalogReleaseDate?: string | null;
  catalogLastUpdated?: string | null;
  catalogStatus?: string | null;
  catalogReasoning?: boolean | null;
  catalogReasoningMethod?: "effort" | "toggle" | "budget_tokens" | "adaptive" | "unknown" | null;
  catalogReasoningEffortLevels?: string[];
  catalogDefaultReasoningEffort?: string | null;
  catalogReasoningBudgetMinTokens?: number | null;
  catalogReasoningBudgetMaxTokens?: number | null;
  catalogReasoningBudgetDefaultTokens?: number | null;
  catalogToolCall?: boolean | null;
  catalogStructuredOutput?: boolean | null;
  catalogAttachment?: boolean | null;
  catalogOpenWeights?: boolean | null;
  catalogInputModalities?: string[];
  catalogOutputModalities?: string[];
  catalogContextLimit?: number | null;
  context?: { policy: ModelContextPolicy; limits: ModelContextLimits; origin?: "account" | "clientEstimate" | "api" | "unknown" };
  catalogInputLimit?: number | null;
  catalogOutputLimit?: number | null;
  catalogCapabilities?: ModelCapabilities | null;
  inputMicroUsdPerMillion: number | null;
  cachedInputMicroUsdPerMillion?: number | null;
  cacheWrite5mMicroUsdPerMillion?: number | null;
  cacheWrite1hMicroUsdPerMillion?: number | null;
  cacheWrite30mMicroUsdPerMillion?: number | null;
  cacheWrite12hMicroUsdPerMillion?: number | null;
  cacheWriteMicroUsdPerMillion?: number | null;
  outputMicroUsdPerMillion: number | null;
  tokenPrice?: TokenPrice | null;
  imageRequestPrices?: ImageRequestPrice[];
  customPrice: boolean;
  reasoningLevels?: string[];
  reasoningSupportedLevels?: string[];
  reasoningAllowedLevels?: string[];
  reasoningConfigurable?: boolean;
  speedSupported?: boolean;
  /** Reference speed tiers narrowed by configured routes, including standard. */
  speedTiers?: DefaultServiceTier[];
  speedTier?: DefaultServiceTier;
  speedConfigurable?: boolean;
};

export type ImageRequestPrice = {
  operation: "generation" | "edit" | string;
  quality: string;
  size: string;
  microUsd: number;
};

/** Validated reference data. Route access and observed prices remain separate. */
export type ModelCapabilities = {
  reasoning?: boolean | null;
  reasoningSource?: string | null;
  reasoningMethod?: ModelSummary["catalogReasoningMethod"];
  reasoningBudgetMinTokens?: number | null;
  reasoningBudgetMaxTokens?: number | null;
  reasoningBudgetDefaultTokens?: number | null;
  reasoningEffortLevels: string[];
  defaultReasoningEffort?: string | null;
  reasoningModes: string[];
  toolCall?: boolean | null;
  structuredOutput?: boolean | null;
  attachment?: boolean | null;
  openWeights?: boolean | null;
  temperature?: boolean | null;
  promptCaching?: boolean | null;
  parallelToolCall?: boolean | null;
  toolChoice?: boolean | null;
  streaming?: boolean | null;
  interleavedSystem?: boolean | null;
  serviceTiers: DefaultServiceTier[];
  inputModalities: string[];
  outputModalities: string[];
  contextLimit?: number | null;
  inputLimit?: number | null;
  outputLimit?: number | null;
};
