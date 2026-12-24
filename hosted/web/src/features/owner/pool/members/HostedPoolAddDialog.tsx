import { useEffect, useState, type ReactNode } from "react";
import { accountSignInMethods } from "@shared/accounts/sign-in/accountSignInMethods";
import type { Rule } from "@/api/models/catalog";
import { readApiSources, type SavedSource } from "@/api/connections/connections";
import { inventoryPollMs, observeControl } from "@/api/control";
import { accountMembershipLimit, type LocalAccount } from "@/api/accounts/localAccounts";
import { redirectOnOwnerUnauthorized } from "@/api/owner/ownerNavigation";
import { pendingSourceSave } from "@/api/connections/sourceIntake";
import { WorkspacePending } from "@/components/WorkspacePending";
import { useLocale } from "@/i18n/LocaleProvider";
import { FailureNotice } from "@shared/ui/FailureNotice";
import { ApiSourceIntakeDialog } from "@/features/owner/sources/ApiSourceIntake";
import { savedSourceHealth } from "@/features/owner/connections/connectionHealth";
import { localAccountQuota } from "@/features/owner/accounts/localAccountQuota";
import { localAccountStatus } from "@/features/owner/accounts/localAccountStatus";
import { localAccountSubscription } from "@/features/owner/accounts/localAccountSubscription";
import { PoolConnectionPicker, type PoolConnectionOption } from "./PoolConnectionPicker";
import type { useLocalAccountInventory } from "@/features/owner/accounts/useLocalAccountInventory";

export function HostedPoolAddDialog({ candidates, local, blocked, busy, close, admit, feedback, intake, onlySource }: {
  candidates: readonly Rule[] | undefined; local?: ReturnType<typeof useLocalAccountInventory> | undefined; blocked: boolean; busy: boolean;
  close: () => void; admit: (rules: Rule[]) => void; feedback: ReactNode;
  intake?: { csrf: string; saved: () => void } | undefined;
  onlySource?: SavedSource;
}) {
  const { t, locale } = useLocale();
  const [revision, setRevision] = useState(0);
  const [sources, setSources] = useState<SavedSource[]>();
  const [sourcesFailed, setSourcesFailed] = useState(false);
  const reload = () => setRevision(n => n + 1);
  useEffect(() => onlySource ? undefined : observeControl(readApiSources, next => {
    setSources(next);
    setSourcesFailed(false);
  }, error => {
    if (!redirectOnOwnerUnauthorized(error)) setSourcesFailed(true);
  }, { pollMs: inventoryPollMs }), [revision, onlySource]);
  const saved = new Map((onlySource ? [onlySource] : sources)?.map(source => [source.id, source]));
  const grouped = new Map<string, Rule[]>();
  const eligible = new Map<string, Rule[]>();
  const eligibleAccounts = new Map<string, LocalAccount>();
  const entries: PoolConnectionOption[] = [];

  for (const rule of candidates ?? []) {
    if (onlySource && rule.source_id !== onlySource.id) continue;
    const source = saved.get(rule.source_id);
    if (source && source.serving?.state !== "enabled") continue;
    const rules = grouped.get(rule.source_id) ?? [];
    rules.push(rule);
    grouped.set(rule.source_id, rules);
  }
  for (const [id, rules] of grouped) {
    const source = saved.get(id);
    const models = new Set(rules.map(rule => rule.model));
    // A refreshed catalog must not silently expand an existing selection.
    const selection = rules.map(rule => `${rule.id}:${rule.revision}`).sort().join(",");
    eligible.set(selection, rules);
    const model = models.size === 1 ? rules[0]!.model : t("keys.modelCount", { count: models.size.toLocaleString(locale) });
    entries.push({
      id: selection, name: source?.label ?? rules[0]!.source, endpoint: source?.endpoint, kind: "api",
      tone: "ready", status: "connections.sourceChecked",
      model, search: [source?.endpoint, model, ...models],
      ...(blocked && { unavailable: "connections.sourceChecked" as const }),
    });
  }
  for (const source of saved.values()) {
    if (grouped.has(source.id) || source.serving?.in_pool) continue;
    const { tone, label: status } = savedSourceHealth(source);
    entries.push({
      id: `source:${source.id}`, name: source.label ?? source.id, endpoint: source.endpoint, kind: "api", tone, status, search: [source.endpoint],
      health: tone === "disabled" ? "disabled" : "error",
      unavailable: source.serving?.state === "enabled" ? "pool.noReadyModels" : status,
    });
  }
  const now = Date.now();
  for (const account of local?.inventory?.items ?? []) {
    if (account.in_pool) continue;
    const { tone, label: status } = localAccountStatus(account, localAccountQuota(account, now, false), now).health;
    const id = `account:${account.id}:${account.revision}`;
    const ready = account.pool_eligible && !local?.unavailable;
    if (ready) eligibleAccounts.set(id, account);
    const route = accountSignInMethods[account.method];
    entries.push({
      id, name: account.label, kind: "account", tone, status,
      plan: localAccountSubscription(account, now).plan, route, search: [account.plan, route],
      ...(!ready && { health: tone === "disabled" ? "disabled" as const : "error" as const,
        unavailable: local?.unavailable ? "unavailable.server" : status }),
    });
  }

  const failed = sourcesFailed || local?.unavailable;
  const loading = (!onlySource && sources === undefined) || (!!local && !local.inventory);
  return <PoolConnectionPicker entries={entries} close={close} busy={busy || !!local?.changing} blocked={!local && blocked}
    accountsAvailable={!!local} accountLimit={accountMembershipLimit}
    ready={!!candidates && !failed && !loading} confirm={ids => {
      const accounts = ids.flatMap(id => eligibleAccounts.get(id) ?? []);
      if (accounts.length === ids.length && local) {
        void local.setMembership(accounts, true).then(saved => { if (saved) close(); });
        return;
      }
      if (!blocked && ids.length && ids.every(id => eligible.has(id))) admit(ids.flatMap(id => eligible.get(id)!));
    }}
    feedback={<>{feedback}
      {failed ? <FailureNotice message={t("unavailable.server")}>
      <button type="button" className="key-button key-secondary" onClick={() => { reload(); local?.refresh(); }}>{t("common.retry")}</button>
    </FailureNotice> : loading && <WorkspacePending className="form-note" />}</>}
    create={intake && { checking: !!pendingSourceSave(),
      render: (close, saved) => <ApiSourceIntakeDialog csrf={intake.csrf} onClose={close}
        onSaved={() => { intake.saved(); reload(); saved(); }} />,
    }} />;
}
