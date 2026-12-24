import type { Rule } from "@/api/models/catalog";
import { poolStatusRank } from "@shared/pool/poolStatus";
import type { LocalAccount } from "@/api/accounts/localAccounts";
import type { Serving } from "@/api/connections/connections";
import type { PoolActivity } from "@/api/pool/poolActivity";
import { isOrderedPoolMode } from "@/api/pool/poolRotation";

export interface PoolMember {
  id: string;
  label: string;
  serving: Serving;
  proxy: boolean;
  models: string[];
  hasVerifiedModels: boolean;
}

export function inventoryForPool(rows: readonly Rule[] | undefined) {
  const members = new Map<string, Omit<PoolMember, "hasVerifiedModels">>();
  const verified = new Set<string>();
  const available = new Set<string>();
  const candidates: Rule[] = [];
  for (const row of rows ?? []) {
    if (row.account_supply) continue;
    if (row.ready) verified.add(row.source_id);
    if (!row.admitted && !row.enabled && row.ready && row.serving?.state === "enabled") {
      candidates.push(row);
      available.add(row.source_id);
    }
    if (!row.admitted || !row.serving?.in_pool) continue;
    let member = members.get(row.source_id);
    if (!member) {
      member = { id: row.source_id, label: row.source, serving: row.serving, proxy: row.proxy, models: [] };
      members.set(row.source_id, member);
    }
    if (!member.models.includes(row.model)) member.models.push(row.model);
  }
  return { members: Array.from(members.values(), member => ({ ...member, hasVerifiedModels: verified.has(member.id) })),
    candidates, availableSources: available.size };
}

// Keep the display order while the live counters are being revalidated.
export type PoolActivityView = PoolActivity | Omit<PoolActivity, "items">;

export function livePoolActivity(view: PoolActivityView | undefined, members: readonly PoolMember[]) {
  const items = view && "items" in view ? view.items : undefined;
  const sources = new Map(members.map(member => [member.id, member.label]));
  const current = new Map<string, { name: string }>();
  const requests = new Map<string, number>();
  const models = new Map<string, { id: string; requests: number }>();
  let total = 0;
  for (const row of items ?? []) {
    current.set(row.source_id, { name: sources.get(row.source_id) ?? row.source });
    requests.set(row.source_id, (requests.get(row.source_id) ?? 0) + row.requests);
    models.set(row.model, { id: row.model, requests: (models.get(row.model)?.requests ?? 0) + row.requests });
    total += row.requests;
  }
  return { total, observed: items !== undefined, current: [...current.values()], models: [...models.values()], requests };
}

export function liveMemberOrder(members: PoolMember[], view: PoolActivityView | undefined) {
  if (!view || !isOrderedPoolMode(view.strategy)) return members;
  const ranks = new Map(view.member_order.map((id, rank) => [id, rank]));
  const rank = (member: PoolMember) => ranks.get(member.id) ?? ranks.size;
  return [...members].sort((a, b) => rank(a) - rank(b) || a.id.localeCompare(b.id, "en"));
}

export function liveAccountMembers<T extends Pick<LocalAccount, "in_pool" | "pool_status" | "pool_rank">>(
  inventory: readonly T[] | undefined,
) {
  const rank = (row: T) => row.pool_rank ?? Number.MAX_SAFE_INTEGER;
  return (inventory ?? []).filter(row => row.in_pool).sort((a, b) =>
    poolStatusRank(a.pool_status) - poolStatusRank(b.pool_status) || rank(a) - rank(b));
}
