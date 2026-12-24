import { sourceProtocolLabels, type GroupProtocols, type ProtocolBindingSource, type SourceWireApi } from "@shared/sources/sourceProtocolBindings";
import type { SourceObservations } from "@shared/sources/sourceStats";
import type { ObservedCatalog } from "@/api/connections/connections";

/** Safe host projection; never include a provider key or native credentials. */
export type OwnerSourcePresentation = Omit<ProtocolBindingSource, "models"> & SourceObservations & {
  baseUrl: string; observedCatalog?: ObservedCatalog; groupOverrides?: GroupProtocols | undefined;
};

export function validSourceEndpoint(value: string) {
  try {
    const url = new URL(value.trim());
    return ["https:", "http:"].includes(url.protocol) && !url.username && !url.password && !url.search && !url.hash;
  } catch { return false; }
}

export interface OwnerSourceConfiguration {
  name: string; baseUrl: string; wireApi: SourceWireApi; groupOverrides?: GroupProtocols | undefined;
}

export function validSourceConfiguration(value: OwnerSourceConfiguration) {
  return value.name.trim().length > 0 && value.name.length <= 80 && validSourceEndpoint(value.baseUrl)
    && Object.hasOwn(sourceProtocolLabels, value.wireApi);
}
