import type { UsageProtocol } from "@/api/usage/usageReport";
import type { MessageKey } from "@/i18n/types";

type Effort = Extract<MessageKey, `reasoning.${string}`>;
export type Reasoning = { requested: Effort | null; effective: Effort | null };

const protocolLabels = {
  responses: "usage.protocol.responses",
  chat_completions: "usage.protocol.chatCompletions",
  messages: "usage.protocol.messages",
  gemini: "usage.protocol.gemini",
  gemini_interactions: "usage.protocol.geminiInteractions",
  images: "usage.protocol.images",
} as const satisfies Record<UsageProtocol, MessageKey>;
export const usageProtocolKey = (protocol: UsageProtocol) => protocolLabels[protocol];
