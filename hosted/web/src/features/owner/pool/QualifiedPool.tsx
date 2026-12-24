import { useCallback, useLayoutEffect, useMemo, useRef, useState } from "react";
import { localAccountCardId } from "@/api/accounts/localAccounts";
import type { readOwnerOverview } from "@/api/owner/ownerSession";
import { useWorkspaceLoad, WorkspacePending } from "@/components/WorkspacePending";
import { useLocale } from "@/i18n/LocaleProvider";
import { FailureNotice } from "@shared/ui/FailureNotice";
import { WorkspaceChangeFailure, WorkspaceFailure } from "@/features/app/WorkspaceFeedback";
import type { OwnerPoolTab } from "@/features/app/routes";
import { forgetReadsWithPrefix, useWorkspaceReads } from "@/features/app/WorkspaceReads";
import { HostedPoolAddDialog } from "./members/HostedPoolAddDialog";
import { inventoryForPool, liveAccountMembers } from "./livePool";
import { LiveMemberEditor } from "./members/LiveMemberEditor";
import { LivePoolRotation } from "./rotation/LivePoolRotation";
import { LocalAccountCard } from "../accounts/LocalAccountCard";
import { InventoryFailure } from "../connections/InventoryFailure";
import { localAccountBoundaries } from "../accounts/localAccountTime";
import { useRelativeTimeClock } from "@shared/hooks/useRelativeTimeClock";
import { LocalAccountDialogs, type LocalAccountDialog } from "../accounts/LocalAccountConnections";
import { PoolMembers } from "./members/PoolMembers";
import { localAccountPoolStatus, localAccountValueInput } from "./members/poolMemberPresentation";
import { poolStatusCounts } from "@shared/pool/poolStatus";
import { PoolWorkspace } from "./PoolWorkspace";
import { OwnerModelCatalog, useOwnerCatalog } from "../models/OwnerModelCatalog";
import { useSourceServing, useSourceServingSession } from "../sources/SourceServing";
import { useOwnerRules } from "../models/useOwnerRules";
import { useLivePoolSelection } from "./useLivePoolSelection";
import type { LocalAccountIdentities } from "../accounts/useLocalAccountIdentities";
import type { useLocalAccountInventory } from "../accounts/useLocalAccountInventory";
import type { OwnerValueVisibility } from "../components/useOwnerValueVisibility";
import { usePoolActivity } from "./usePoolActivity";
import "./live-pool.css";

type Session = Awaited<ReturnType<typeof readOwnerOverview>>;
export function QualifiedPool({ session, tab: requestedTab, onTabChange, local, identities, valueVisibility }: {
  session: Session; tab: OwnerPoolTab; onTabChange: (tab: OwnerPoolTab) => void;
  local: ReturnType<typeof useLocalAccountInventory>; identities: LocalAccountIdentities; valueVisibility: OwnerValueVisibility;
}) {
  const { t } = useLocale();
  const root = useRef<HTMLDivElement>(null);
  const addButton = useRef<HTMLButtonElement>(null);
  const reads = useWorkspaceReads();
  const [adding, setAdding] = useState(false);
  const { rows, publications, apply, admit, setPoolAccess, priceActions, editPricing, blocked, busy, failedRead, clearError, feedback, refresh } =
    useOwnerRules(session.csrf, () => { refreshConnections(); setAdding(false); }, adding);
  const [editing, setEditing] = useState<string>();
  const [rotationScopes, setRotationScopes] = useState<{ accounts: boolean; api: boolean }>();
  const [readRevision, setReadRevision] = useState(0);
  const closeRotation = useCallback(() => setRotationScopes(undefined), []);
  const savedApiRotation = useCallback(() => setReadRevision(n => n + 1), []);
  const { members, candidates } = useMemo(() => inventoryForPool(rows), [rows]);
  const canAddSource = session.connectionMethods.includes("api_key");
  const [shownTab, setShownTab] = useState(requestedTab);
  const [accountDialog, setAccountDialog] = useState<LocalAccountDialog>();
  const localItems = local.inventory?.items;
  const accountsPending = session.localAccountWorkspace && !localItems && !local.unavailable;
  const editable = session.mode === "qualification";
  const catalog = useOwnerCatalog({ rows, publications, localAccounts: session.localAccountWorkspace === true,
    csrf: session.csrf, editable, blocked, active: requestedTab === "models" || shownTab === "models" });
  const { view, pending: activityPending } = usePoolActivity(readRevision, requestedTab === "members" || shownTab === "members");
  const pending = !failedRead && (requestedTab === "members" ? !rows || accountsPending || activityPending : !publications || catalog.pending);
  const tab = pending ? shownTab : requestedTab;
  useLayoutEffect(() => { if (!pending) setShownTab(requestedTab); }, [pending, requestedTab]);
  useWorkspaceLoad(pending);
  const memberTab = tab === "members";
  const accountMembers = useMemo(() => liveAccountMembers(localItems), [localItems]);
  const hasAccounts = accountMembers.length > 0;
  const canReveal = accountMembers.some(account => account.identity_available);
  const showMembers = members.length > 0 || hasAccounts || !!rows && !accountsPending;
  const values = hasAccounts ? valueVisibility.account : valueVisibility.source;
  const boundaries = useMemo(() => accountMembers.flatMap(localAccountBoundaries), [accountMembers]);
  const now = useRelativeTimeClock([], memberTab ? boundaries : []);
  const estimates = useMemo(() => accountMembers.map(account => ({
    id: localAccountCardId(account), account: localAccountValueInput(account, now),
  })), [accountMembers, now]);
  const { clearWriteFailure } = local;
  const openAccount = useCallback((dialog: LocalAccountDialog) => {
    clearWriteFailure();
    setAccountDialog(dialog);
  }, [clearWriteFailure]);
  const apiRotation = editable && view?.strategy !== null && (!session.localAccountWorkspace || members.length > 0);
  const accountRotation = !!session.localAccountWorkspace && (hasAccounts || !apiRotation);
  const modelRoutes = editable && catalog.byModel.size > 0 ? catalog.byModel : undefined;
  const member = members.find(item => item.id === editing);
  const focusTab = useCallback(() => {
    root.current?.querySelector<HTMLButtonElement>(".relay-tabs button[aria-pressed=true]")?.focus();
  }, []);
  function refreshConnections() {
    forgetReadsWithPrefix(reads, "connections:api:");
  }
  const { inventoryVersion } = useSourceServingSession();
  useLayoutEffect(() => {
    const card = document.activeElement?.closest(".live-pool-card");
    if (inventoryVersion && card && root.current?.contains(card)) focusTab();
  }, [inventoryVersion, focusTab]);
  const lifecycle = useSourceServing({ sources: members, stale: blocked || !rows, focusTab, refresh });
  const selection = useLivePoolSelection({ members, accounts: accountMembers, local, lifecycle, editable, active: memberTab,
    busy, addButton, focusTab });
  function select(next: OwnerPoolTab) {
    if (busy || local.changing || selection.running || requestedTab === next) return;
    onTabChange(next); clearError(); local.clearWriteFailure();
  }
  function closePicker() { setAdding(false); local.clearWriteFailure(); }
  const localFeedback = local.writeFailed && accountDialog?.kind !== "proxy" && accountDialog?.kind !== "member"
    ? adding ? <FailureNotice title={local.partial ? t("change.partialTitle") : undefined} message={t(local.writeFailed)} />
      : <WorkspaceChangeFailure partial={local.partial} message={t(local.writeFailed)} cause={local.writeCause} /> : null;
  const accounts = localItems && {
    total: accountMembers.length,
    statuses: poolStatusCounts(accountMembers, account => ({ status: localAccountPoolStatus(account, now) })),
    economics: memberTab && hasAccounts && values.visible ? { accounts: estimates, nowMs: now } : undefined,
    cards: accountMembers.map(account => <LocalAccountCard key={localAccountCardId(account)}
      account={account} local={local.card} signInMethods={local.signInMethods}
      valuesVisible={valueVisibility.account.visible} active={memberTab}
      name={memberTab ? identities.name(account) : account.label}
      editMember={local.inventory?.memberRules === true} poolView {...selection.accountCard(account)}
      focusFallback={focusTab} open={openAccount} />),
  };
  return <div ref={root} className="live-pool">
    <PoolWorkspace tab={tab} select={select} addButton={addButton}
      add={editable || session.localAccountWorkspace ? { run: () => { local.clearWriteFailure(); setAdding(true); },
        disabled: selection.running || (session.localAccountWorkspace ? local.changing || busy : lifecycle.blocked) } : undefined}
      feedback={<>{!adding && <>{feedback}{localFeedback}</>}
        {memberTab && !adding && session.localAccountWorkspace && <InventoryFailure state={local} />}
        {memberTab && canReveal && identities.failed && <WorkspaceFailure message={t("localAccounts.identitiesFailed")} />}
      </>}
      members={showMembers ? <PoolMembers view={view} members={members} accounts={accounts} onEdit={setEditing} active={memberTab}
        spendingVisible={memberTab && valueVisibility.source.visible} revision={readRevision}
        blocked={item => selection.running || lifecycle.blocked || lifecycle.waiting(item)}
        selection={selection.controls} selectCard={selection.sourceCard}
        commands={{
          rotation: accountRotation || apiRotation || modelRoutes ? { run: () => setRotationScopes({ accounts: accountRotation, api: apiRotation }),
            disabled: selection.running || (accountRotation ? accountsPending || local.changing : lifecycle.blocked) } : undefined,
          values: { label: hasAccounts ? "connections.showAccountEstimates" : "pool.sourceSpend",
            ...(hasAccounts && { hideLabel: "connections.hideAccountEstimates" }),
            visible: values.visible, disabled: !members.length && !hasAccounts, run: values.toggle },
          identities: canReveal ? identities : undefined,
          refresh: { run: () => { refresh(); local.refresh(); setReadRevision(n => n + 1); }, disabled: busy || local.refreshing },
        }}
        onRemove={item => lifecycle.select(item, "park")}
        onToggleServing={editable ? item => lifecycle.select(item, item.serving.state === "paused" ? "resume" : "pause") : undefined} />
        : memberTab && rows && accountsPending && <WorkspacePending />}
      models={rows && publications && <OwnerModelCatalog data={catalog} publications={publications} apply={apply}
        priceActions={priceActions} editPricing={editPricing} refreshRules={refresh}
        setPoolAccess={setPoolAccess} csrf={session.csrf} active={tab === "models"} blocked={lifecycle.blocked}
        editable={editable} />}>
      {adding && <HostedPoolAddDialog candidates={rows ? candidates : undefined} blocked={!editable || lifecycle.blocked}
        busy={busy} feedback={<>{feedback}{localFeedback}</>} close={closePicker}
        local={session.localAccountWorkspace ? local : undefined}
        intake={canAddSource && editable ? { csrf: session.csrf, saved: refreshConnections } : undefined}
        admit={rules => { void admit(rules); }} />}
      <LocalAccountDialogs csrf={session.csrf} dialog={accountDialog} local={local} close={() => setAccountDialog(undefined)}
        connected={() => { setAccountDialog(undefined); local.refresh(); }} />
      {member && <LiveMemberEditor key={member.id} member={member} csrf={session.csrf}
        workerEnabled={session.sourceCatalogRefresh}
        blocked={lifecycle.blocked || lifecycle.waiting(member)} close={() => setEditing(undefined)}
        saved={() => { setEditing(undefined); refresh(); }}
        change={action => { setEditing(undefined); lifecycle.select(member, action); }} />}
      {rotationScopes && <LivePoolRotation csrf={session.csrf} {...rotationScopes} close={closeRotation} savedApi={savedApiRotation}
        modelRoutes={modelRoutes} blocked={blocked} refreshRules={refresh} />}
      {lifecycle.dialog}
      {selection.dialog}
    </PoolWorkspace>
  </div>;
}
