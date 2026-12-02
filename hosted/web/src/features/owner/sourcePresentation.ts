import type { ProtocolBindingSource, SourceWireApi } from "../../../../../shared/frontend/sourceProtocolBindings";
import type { SourceObservations } from "../../../../../shared/frontend/sourceStats";
import type { ObservedCatalog } from "../../api/connections";

/** Safe host projection; never include a provider key or native credentials. */
export type OwnerSourcePresentation = Omit<ProtocolBindingSource, "models"> & SourceObservations & {
  baseUrl: string; observedCatalog?: ObservedCatalog;
};

export const sourceProtocolLabels = {
  responses: "Responses", chat_completions: "Chat Completions", messages: "Messages",
  gemini: "Gemini", gemini_interactions: "Gemini Interactions",
} as const satisfies Record<SourceWireApi, string>;

/** Display only an endpoint, never credentials, query tokens or fragments. */
export function sourceEndpoint(value: string | undefined) {
  try {
    const url = new URL(value ?? "");
    return ["https:", "http:"].includes(url.protocol) ? `${url.origin}${url.pathname.replace(/\/$/, "")}` : null;
  } catch { return null; }
}

export function validSourceEndpoint(value: string) {
  try {
    const url = new URL(value.trim());
    return ["https:", "http:"].includes(url.protocol) && !url.username && !url.password && !url.search && !url.hash;
  } catch { return false; }
}

export interface OwnerSourceConfiguration { name: string; baseUrl: string; wireApi: SourceWireApi }

export function validSourceConfiguration(value: OwnerSourceConfiguration) {
  return value.name.trim().length > 0 && value.name.length <= 80 && validSourceEndpoint(value.baseUrl)
    && Object.hasOwn(sourceProtocolLabels, value.wireApi);
}

export function sourceModelIds(source: OwnerSourcePresentation | undefined, models: string[]) {
  return [...new Set([...(source?.observedCatalog?.models ?? []), ...models])].sort();
}
