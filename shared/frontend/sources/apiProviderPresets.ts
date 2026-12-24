import type { SourceWireApi } from "./sourceProtocolBindings";

export const providerOrder = [
  "openai", "anthropic", "gemini", "deepseek", "groq", "mistral",
  "moonshot", "kimi", "minimax", "openrouter", "zenith", "custom",
] as const;

export type ApiProviderKind = (typeof providerOrder)[number];
type ProviderPreset = {
  kind: ApiProviderKind;
  name: string;
  baseUrl: string;
  wireApi: SourceWireApi;
  pricingProvider: string | null;
  officialProviderFamily: string | null;
};

export const providerDefaults: Readonly<Record<ApiProviderKind, ProviderPreset>> = {
  zenith: {
    kind: "zenith",
    name: "Zenith API",
    baseUrl: "https://api.zenithmarket.dev/v1",
    pricingProvider: null,
    officialProviderFamily: null,
    wireApi: "responses",
  },
  openai: {
    kind: "openai",
    name: "OpenAI",
    baseUrl: "https://api.openai.com/v1",
    pricingProvider: "openai",
    officialProviderFamily: "openai",
    wireApi: "responses",
  },
  openrouter: {
    kind: "openrouter",
    name: "OpenRouter",
    baseUrl: "https://openrouter.ai/api/v1",
    pricingProvider: "openrouter",
    officialProviderFamily: null,
    wireApi: "chat_completions",
  },
  anthropic: {
    kind: "anthropic",
    name: "Anthropic",
    baseUrl: "https://api.anthropic.com/v1",
    pricingProvider: "anthropic",
    officialProviderFamily: "anthropic",
    wireApi: "messages",
  },
  gemini: {
    kind: "gemini",
    name: "Google Gemini",
    baseUrl: "https://generativelanguage.googleapis.com/v1beta",
    pricingProvider: "gemini",
    officialProviderFamily: "gemini",
    wireApi: "gemini",
  },
  deepseek: {
    kind: "deepseek",
    name: "DeepSeek",
    baseUrl: "https://api.deepseek.com/v1",
    pricingProvider: "deepseek",
    officialProviderFamily: "deepseek",
    wireApi: "chat_completions",
  },
  groq: {
    kind: "groq",
    name: "Groq",
    baseUrl: "https://api.groq.com/openai/v1",
    pricingProvider: "groq",
    officialProviderFamily: "groq",
    wireApi: "chat_completions",
  },
  mistral: {
    kind: "mistral",
    name: "Mistral",
    baseUrl: "https://api.mistral.ai/v1",
    pricingProvider: "mistral",
    officialProviderFamily: "mistral",
    wireApi: "chat_completions",
  },
  moonshot: {
    kind: "moonshot",
    name: "Moonshot / Kimi API",
    baseUrl: "https://api.moonshot.ai/v1",
    pricingProvider: "moonshot",
    officialProviderFamily: "moonshot",
    wireApi: "responses",
  },
  kimi: {
    kind: "kimi",
    name: "Kimi Code",
    baseUrl: "https://api.kimi.ai/coding/v1/messages",
    pricingProvider: null,
    officialProviderFamily: null,
    wireApi: "messages",
  },
  minimax: {
    kind: "minimax",
    name: "MiniMax",
    baseUrl: "https://api.minimax.io/v1",
    pricingProvider: "minimax",
    officialProviderFamily: "minimax",
    wireApi: "chat_completions",
  },
  custom: {
    kind: "custom",
    name: "",
    baseUrl: "",
    pricingProvider: null,
    officialProviderFamily: null,
    wireApi: "responses",
  },
};
