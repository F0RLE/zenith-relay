import { Fragment, useCallback, useState, type ComponentProps, type ReactNode } from "react";
import { createQueryMatcher } from "@shared/collections/collectionHelpers";
import { inventoryCounts, inventoryFilters, isInventoryFilter, matchesInventoryFilter, type InventoryFilter } from "@shared/connections/connectionInventory";
import { inventorySummaryStats } from "@shared/connections/summaryStats";
import { Cloud, DollarSign, GroupByPlan, Search, UserRound } from "@/components/Icons";
import { WorkspaceEmpty } from "@/components/WorkspaceEmpty";
import { useLocale } from "@/i18n/LocaleProvider";
import type { MessageKey } from "@/i18n/types";
import { AccountIdentityButton, ConnectionCommandButton, ConnectionControls, ConnectionRefreshButton,
  type AccountIdentityCommand, type ConnectionFilter, type ConnectionRefresh } from "./ConnectionControls";
import { useResourceSelection } from "./useResourceSelection";

type Counts = ReturnType<typeof inventoryCounts>;
type Facet = Pick<ConnectionFilter, "value" | "options" | "onChange">;
type Toggle = { pressed: boolean; toggle: () => void };
type Kind = "account" | "api";

const facetValue = (label: string) => `value:${label}`;

function connectionFacetOptions(labels: string[], all: string, unknown: string, locale: string) {
  const unique = [...new Set(labels)];
  unique.sort((a, b) => a && b ? a.localeCompare(b, locale) : Number(!a) - Number(!b));
  return [{ value: "all", label: all }, ...unique.map(label => ({ value: facetValue(label), label: label || unknown }))];
}

type InventoryFields = {
  search: readonly (string | readonly string[] | undefined)[];
  plan?: string;
  auth?: string;
  inPool?: boolean | undefined;
  paused?: boolean;
  error?: boolean;
  revoked?: boolean;
};

export function useConnectionInventory<T extends { id: string }>(kind: Kind, items: readonly T[] | undefined,
  describe: (item: T) => InventoryFields, canSelect?: (item: T) => boolean, key?: (item: T) => string) {
  const { t, locale } = useLocale();
  const [query, setQuery] = useState("");
  const [state, setState] = useState<InventoryFilter | "revoked">("all");
  const [planFilter, setPlanFilter] = useState("all");
  const [authFilter, setAuthFilter] = useState("all");
  const [grouped, setGrouped] = useState(false);
  const rows = (items ?? []).map(item => ({ item, ...describe(item) }));
  const account = kind === "account";
  const all = t("connections.filterAll");
  const unknown = t("common.unknown");
  const options = (field: "plan" | "auth") => connectionFacetOptions(rows.map(row => row[field] ?? ""), all, unknown, locale);
  const planOptions = account ? options("plan") : [];
  const authOptions = account ? options("auth") : [];
  const plan = planOptions.some(option => option.value === planFilter) ? planFilter : "all";
  const auth = authOptions.some(option => option.value === authFilter) ? authFilter : "all";
  const matches = createQueryMatcher(query, locale);
  const matching = rows.filter(row =>
    (!matches || matches(...row.search, row.plan, row.auth))
    && (state === "revoked" ? row.revoked : matchesInventoryFilter(row, state))
    && (plan === "all" || plan === facetValue(row.plan ?? ""))
    && (auth === "all" || auth === facetValue(row.auth ?? "")));
  const visible = matching.map(row => row.item);
  const selectable = canSelect ? visible.filter(canSelect) : visible;
  const selection = useResourceSelection(selectable, key);
  const { clear } = selection;
  const change = (setValue: (value: string) => void) => (value: string) => {
    setValue(value);
    clear();
  };
  const reset = useCallback(() => {
    setQuery(""); setState("all"); setPlanFilter("all"); setAuthFilter("all"); clear();
  }, [clear]);
  return {
    visible, selection, selectable, reset,
    filtered: !!matches || state !== "all" || plan !== "all" || auth !== "all",
    groups: account && grouped ? planOptions.slice(1).map(option => ({
      ...option, items: matching.filter(row => facetValue(row.plan ?? "") === option.value).map(row => row.item),
    })).filter(group => group.items.length) : undefined,
    controls: {
      kind, query, onQuery: change(setQuery), state,
      onState: change(value => { if (value === "revoked" || isInventoryFilter(value)) setState(value); }),
      counts: items && inventoryCounts(rows, row => row),
      plan: account ? { value: plan, options: planOptions, onChange: change(setPlanFilter) } : undefined,
      auth: account ? { value: auth, options: authOptions, onChange: change(setAuthFilter) } : undefined,
      groupByPlan: account ? { pressed: grouped, toggle: () => setGrouped(value => !value) } : undefined,
    },
  };
}

export function ConnectionInventoryGrid<T>({ items, groups, renderCard }: {
  items: readonly T[];
  groups?: { value: string; label: string; items: T[] }[] | undefined;
  renderCard: (item: T) => ReactNode;
}) {
  const { locale } = useLocale();
  return <div className="owner-resource-grid">{groups ? groups.map(group => <Fragment key={group.value}>
    <h2 className="owner-connection-plan-heading">{group.label} <span>{group.items.length.toLocaleString(locale)}</span></h2>
    {group.items.map(renderCard)}
  </Fragment>) : items.map(renderCard)}</div>;
}

export function ConnectionInventoryControls({ kind, counts, state, onState, revokedFilter, plan, auth, groupByPlan,
  values, identities, refresh, order, ...controls }: Pick<ComponentProps<typeof ConnectionControls>, "query" | "onQuery" | "selection" | "paged"> & {
  kind: Kind;
  counts?: Counts | undefined;
  state: string;
  onState?: (value: string) => void;
  revokedFilter?: boolean;
  plan?: Facet | undefined;
  auth?: Facet | undefined;
  groupByPlan?: Toggle | undefined;
  values?: Partial<Toggle> & { label: MessageKey; hint?: MessageKey; disabled?: boolean };
  identities?: AccountIdentityCommand | undefined;
  refresh?: ConnectionRefresh;
  order?: ReactNode;
}) {
  const { t } = useLocale();
  const account = kind === "account";
  const all = t("connections.filterAll");
  const allOnly = { value: "all", options: [{ value: "all", label: all }] };
  const labels: Record<InventoryFilter, MessageKey> = {
    all: account ? "connections.filterAll" : "connections.allStates",
    pool: "connections.inPool", outside: "connections.outsidePool",
    error: "connections.withErrors", disabled: "connections.disabled",
  };
  const options: { value: string; label: MessageKey }[] = inventoryFilters.map(value => ({ value, label: labels[value] }));
  if (revokedFilter) options.push({ value: "revoked", label: "connections.credentialRevoked" });
  const filters: ConnectionFilter[] = [{
    label: account ? "nav.pool" : "connections.connectionState", value: state, prefix: account,
    options: options.map(({ value, label }) => ({ value, label: t(label) })), ...(onState && { onChange: onState }),
  }];
  if (account) filters.push(
    { label: "connections.subscription", prefix: true, ...(plan ?? allOnly) },
    { label: "connections.authFilter", prefix: true, ...(auth ?? allOnly) },
  );
  return <ConnectionControls {...controls} layout={account ? "accounts" : undefined}
    selection={controls.selection ?? (account ? { visible: 0, count: 0 } : undefined)}
    stats={counts && inventorySummaryStats(counts, {
      total: "connections.total", inPool: "connections.inPool", errors: "connections.withErrors", disabled: "connections.disabled",
    }, account ? <UserRound aria-hidden /> : <Cloud aria-hidden />)} filters={filters} tools={<>
      {account && <ConnectionCommandButton label="connections.groupBySubscription" icon={<GroupByPlan />}
        disabled={!groupByPlan} pressed={groupByPlan?.pressed} onClick={groupByPlan?.toggle} />}
      {order}
      {values && <ConnectionCommandButton label={values.label} hint={values.hint ?? values.label}
        icon={<DollarSign />} pressed={values.pressed} disabled={!values.toggle || values.disabled === true} onClick={values.toggle} />}
      {identities && <AccountIdentityButton {...identities} />}
      <ConnectionRefreshButton refresh={refresh}
        unavailable={account ? "connections.quotaRefreshUnavailable" : "connections.refreshUnavailable"} />
    </>} />;
}

export function ConnectionInventoryEmpty({ kind, filtered }: { kind: Kind; filtered?: boolean }) {
  const { t } = useLocale();
  return <WorkspaceEmpty icon={filtered ? Search : kind === "account" ? UserRound : Cloud}
    title={t(filtered ? "connections.noConnectionsFound" : kind === "account" ? "connections.noProviderAccounts" : "connections.noSavedConnections")} />;
}
