import type { SourceSummary } from "@/features/relay/api/types";
import { compareStableText, createQueryMatcher } from "@shared/collections/collectionHelpers";
import { compareRoutingOrder } from "@/features/relay/routingOrder";
import { sourceProtocolCapabilities } from "@shared/sources/sourceProtocolBindings";
import { poolMemberKey } from "@shared/pool/poolRotation";
import { sourceHost } from "@/features/relay/sourceUrl";

export { sourceStatus } from "@shared/connections/connectionStatus";

export type SourceSortKey = "runtime" | "status" | "name" | "server" | "models";
export type SourceSortDirection = "asc" | "desc";

const protocolsBySource = new WeakMap<SourceSummary, ReturnType<typeof sourceProtocolCapabilities>>();

/** Search and launch share validated routes for the same immutable runtime source. */
export function sourceListProtocols(source: SourceSummary) {
  const current = protocolsBySource.get(source);
  if (current) return current;
  const capabilities = sourceProtocolCapabilities(source);
  protocolsBySource.set(source, capabilities);
  return capabilities;
}

const sourceStatusRank: Record<SourceSummary["operationalStatus"], number> = {
  disabled: 0,
  unavailable: 1,
  quotaWait: 2,
  rotation: 3,
};

function sourceComparator(
  key: SourceSortKey,
  visible: readonly SourceSummary[],
  runtimePosition: ReadonlyMap<string, number>,
): (left: SourceSummary, right: SourceSummary) => number {
  switch (key) {
    case "runtime": return (left, right) => compareRoutingOrder(
      poolMemberKey({ kind: "source", id: left.id }), poolMemberKey({ kind: "source", id: right.id }), runtimePosition,
    );
    case "status": return (left, right) => sourceStatusRank[left.operationalStatus] - sourceStatusRank[right.operationalStatus];
    case "models": return (left, right) => left.models.length - right.models.length;
    case "name": return (left, right) => compareStableText(left.name, right.name);
    case "server": {
      const hosts = new Map(visible.map((source) => [source, sourceHost(source.baseUrl)]));
      return (left, right) => compareStableText(hosts.get(left)!, hosts.get(right)!);
    }
  }
}

export function filterAndSortSources(
  sources: readonly SourceSummary[],
  query: string,
  key: SourceSortKey,
  direction: SourceSortDirection,
  runtimePosition: ReadonlyMap<string, number>,
) {
  const matches = createQueryMatcher(query);
  const visible = matches
    ? sources.filter((source) => matches(source.name, source.baseUrl, source.models)
      || matches(sourceListProtocols(source).protocols))
    : [...sources];
  if (visible.length < 2) return visible;
  const compare = sourceComparator(key, visible, runtimePosition);
  const order = key !== "runtime" && direction === "desc" ? -1 : 1;
  return visible.sort((left, right) => order * compare(left, right)
    || compareStableText(left.name, right.name)
    || compareStableText(left.id, right.id));
}
