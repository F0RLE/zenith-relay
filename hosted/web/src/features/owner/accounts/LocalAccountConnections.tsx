import { useCallback, useState } from "react";
import { accountSignInMethods, type AccountSignInMethod } from "@shared/accounts/sign-in/accountSignInMethods";
import { accountMoveTooLarge } from "@shared/accounts/transfer/accountMove";
import { accountExportLimit, accountMembershipLimit, localAccountCardId, type LocalAccount } from "@/api/accounts/localAccounts";
import { ActionConfirmationDialog } from "@/components/ActionConfirmationDialog";
import { Download, ListMinus, ListPlus, Monitor, Trash } from "@/components/Icons";
import { WorkspacePending } from "@/components/WorkspacePending";
import { InventoryFailure } from "../connections/InventoryFailure";
import { FailureNotice } from "@shared/ui/FailureNotice";
import { useWorkspaceFeedback, WorkspaceChangeFailure, WorkspaceFailure } from "@/features/app/WorkspaceFeedback";
import { useLocale } from "@/i18n/LocaleProvider";
import { moveErrorLabels } from "@/i18n/sharedMessages";
import { ConnectionCommandButton } from "../connections/ConnectionControls";
import { savedAccountHealth } from "../connections/connectionHealth";
import { ConnectionInventoryControls, ConnectionInventoryEmpty, ConnectionInventoryGrid, useConnectionInventory } from "../connections/ConnectionInventoryControls";
import { LocalAccountCard } from "./LocalAccountCard";
import { useRelativeTimeClock } from "@shared/hooks/useRelativeTimeClock";
import { localAccountSubscription } from "./localAccountSubscription";
import { LocalAccountMemberEditor } from "../pool/members/LocalAccountMemberEditor";
import { LocalAccountNotes } from "./LocalAccountNotes";
import { LocalAccountProxy } from "./LocalAccountProxy";
import { LocalAccountSignIn } from "./sign-in/LocalAccountSignIn";
import { desktopAccess } from "@/api/desktopAuthorization";
import { LocalAccountStatusDialog } from "./LocalAccountStatusDialog";
import { LocalAccountExport } from "./transfer/LocalAccountExport";
import { LocalAccountImport } from "./transfer/LocalAccountTransfer";
import type { LocalAccountIdentities } from "./useLocalAccountIdentities";
import type { useLocalAccountInventory } from "./useLocalAccountInventory";
import type { LocalAccountStatusDetail } from "./localAccountStatus";
import type { OwnerValueVisibility } from "../components/useOwnerValueVisibility";
import { useNativeAccountMove } from "./transfer/useNativeAccountMove";

export type LocalAccountDialog =
  | { kind: "import" }
  | { kind: "signIn"; target?: LocalAccount; attachMethod?: AccountSignInMethod; quotaOnly?: boolean; takeInitialTab?: () => Window | null }
  | { kind: "notes"; target: LocalAccount }
  | { kind: "proxy"; target: LocalAccount }
  | { kind: "member"; target: LocalAccount; focusCost?: boolean }
  | { kind: "status"; target: LocalAccount; detail: LocalAccountStatusDetail; focusFallback: () => void }
  | { kind: "export"; ids: string[] };

export function LocalAccountConnections({ csrf, dialog, setDialog, local, focusTab, identities, values }: {
  csrf: string; dialog: LocalAccountDialog | undefined; setDialog: (dialog: LocalAccountDialog | undefined) => void;
  local: ReturnType<typeof useLocalAccountInventory>; focusTab: () => void;
  identities: LocalAccountIdentities; values: OwnerValueVisibility["account"];
}) {
  const { t, locale } = useLocale();
  const { inventory, signInMethods, allowTransfer, refreshing, unavailable, refresh, changing, writeFailed } = local;
  const move = useNativeAccountMove(refresh, allowTransfer && !desktopAccess()?.strict);
  const [moveReview, setMoveReview] = useState<readonly LocalAccount[]>();
  const { success, failure } = useWorkspaceFeedback();
  const accounts = inventory?.items;
  const canReveal = accounts?.some(account => account.identity_available);
  const now = useRelativeTimeClock([], accounts?.flatMap(account =>
    account.linked_subscriptions?.map(reader => reader.access_only_expires_at_ms) ?? []));
  const { visible: valuesVisible, toggle: toggleValues } = values;
  const { controls, visible, selection, selectable, filtered, groups, reset } = useConnectionInventory(
    "account", accounts, account => ({
      search: [account.label, identities.name(account), account.note],
      plan: localAccountSubscription(account, now).plan, auth: accountSignInMethods[account.method],
      inPool: account.in_pool, paused: !account.enabled || account.in_pool && account.draining === true,
      error: savedAccountHealth(account).tone === "error",
    }), () => !unavailable, localAccountCardId,
  );
  const close = useCallback(() => setDialog(undefined), [setDialog]);
  const adding = dialog?.kind === "signIn" && !dialog.target;
  const connected = () => {
    if (adding) reset();
    close();
    refresh();
  };
  function openExport(ids: string[]) {
    if (!unavailable && ids.length > 0 && ids.length <= accountExportLimit) setDialog({ kind: "export", ids });
  }
  const selectedExportIds = selection.selected.filter(account => account.exportable).map(account => account.id);
  const moveTooLarge = accountMoveTooLarge(selection.selected, account => account.methods?.length ?? 1);
  const joining = selection.selected.filter(account => account.pool_eligible && !account.in_pool);
  const leaving = selection.selected.filter(account => account.in_pool);
  const busyHint = changing || refreshing ? "common.loading" : undefined;
  async function setSelectedMembership(targets: readonly LocalAccount[], inPool: boolean) {
    if (await local.setMembership(targets, inPool)) selection.deselect(targets.map(localAccountCardId));
  }
  async function moveAccounts(targets: readonly LocalAccount[]) {
    if (await move.move(targets)) {
      selection.deselect(targets.map(localAccountCardId));
      success(t("accountMove.done"));
    }
    setMoveReview(undefined);
  }
  return <>
    <ConnectionInventoryControls {...controls}
      {...(accounts?.length ? { values: { label: "connections.showAccountEstimates", hint: valuesVisible
        ? "connections.hideAccountEstimates" : "connections.showAccountEstimates",
        pressed: valuesVisible, toggle: toggleValues } } as const : {})}
      identities={canReveal ? identities : undefined}
      refresh={{ run: refresh, disabled: refreshing }} selection={{
        visible: selectable.length, count: selection.selected.length, clear: selection.clear, toggleAll: selection.toggleAll,
        actions: <>
          {joining.length > 0 && <ConnectionCommandButton label="connections.addToPool" icon={<ListPlus aria-hidden="true" />}
            disabled={joining.length > accountMembershipLimit} unavailable={busyHint} onClick={() => void setSelectedMembership(joining, true)} />}
          {leaving.length > 0 && <ConnectionCommandButton label="connections.removeFromPool" icon={<ListMinus aria-hidden="true" />}
            disabled={leaving.length > accountMembershipLimit} unavailable={busyHint} onClick={() => void setSelectedMembership(leaving, false)} />}
          {allowTransfer && <ConnectionCommandButton label="localAccounts.export" icon={<Download aria-hidden="true" />} dialog
            disabled={selectedExportIds.length > accountExportLimit}
            unavailable={busyHint ?? (selectedExportIds.length ? undefined : "localAccounts.exportSelectionUnavailable")}
            onClick={() => openExport(selectedExportIds)} />}
          {move.available && <ConnectionCommandButton label="accountMove.toDesktop" icon={<Monitor aria-hidden="true" />} dialog
            disabled={move.moving} unavailable={moveTooLarge ? "accountMove.error.invalid" : busyHint}
            onClick={() => setMoveReview(selection.selected)} />}
          {inventory?.trashed !== undefined && <ConnectionCommandButton label="connections.moveToTrash" icon={<Trash aria-hidden="true" />}
            danger unavailable={busyHint} onClick={() => void local.trashSelected(selection.selected).then(selection.deselect)} />}
        </>,
      }} />
    {move.pending && <button className="key-button key-secondary" type="button" disabled={move.moving}
      onClick={() => void moveAccounts([])}>{t("accountMove.resume")}</button>}
    {move.error && <WorkspaceFailure message={t(moveErrorLabels[move.error])} />}
    {signInMethods?.length === 0 && !unavailable &&
      <FailureNotice message={t("localAccounts.noSignInMethod")} />}
    {moveReview && <ActionConfirmationDialog title={t("accountMove.toDesktop")}
      consequence={t("accountMove.toDesktopEffect", { count: moveReview.length.toLocaleString(locale) })}
      confirmLabel={t("accountMove.move")} busy={move.moving}
      blocked={!move.available || changing || unavailable} focusFallback={focusTab}
      close={() => setMoveReview(undefined)} confirm={() => void moveAccounts(moveReview)} />}
    {writeFailed && dialog?.kind !== "proxy" && <WorkspaceChangeFailure
      partial={local.partial} message={t(writeFailed)} cause={local.writeCause} />}
    {canReveal && identities.failed && <WorkspaceFailure message={t("localAccounts.identitiesFailed")} />}
    <InventoryFailure state={local} />
    {visible.length > 0 ? <ConnectionInventoryGrid items={visible} groups={groups} renderCard={account =>
      <LocalAccountCard key={localAccountCardId(account)} account={account} local={local.card} signInMethods={signInMethods}
        valuesVisible={valuesVisible} open={setDialog}
        editMember={!!inventory?.memberRules}
        name={identities.name(account)}
        checked={selection.selectedIds.has(localAccountCardId(account))} selectionId={localAccountCardId(account)} toggle={selection.toggle}
        focusFallback={focusTab} />} />
      : !unavailable && (accounts ? <ConnectionInventoryEmpty kind="account" filtered={filtered} /> : <WorkspacePending className="form-note" />)}
    {allowTransfer && <LocalAccountImport csrf={csrf} open={dialog?.kind === "import"} onClose={close}
      onOpen={() => setDialog({ kind: "import" })} onFinished={result => {
        if (result) {
          const count = result.count.toLocaleString(locale);
          if (result.skipped) failure({ brief: t("feedback.partial"),
            message: t("localAccounts.importSkipped", { count, skipped: result.skipped.toLocaleString(locale) }) });
          else success(t("connections.importDone", { count }));
        }
        reset();
        close();
        refresh();
      }} />}
    <LocalAccountDialogs csrf={csrf} dialog={dialog} local={local} close={close} connected={connected} />
  </>;
}

export function LocalAccountDialogs({ csrf, dialog, local, close, connected }: {
  csrf: string; dialog: LocalAccountDialog | undefined; local: ReturnType<typeof useLocalAccountInventory>;
  close: () => void; connected: () => void;
}) {
  if (dialog?.kind === "signIn" && local.signInMethods?.length) return <LocalAccountSignIn key={`${dialog.target?.id ?? "new"}:${dialog.attachMethod ?? ""}`} csrf={csrf}
    serverAccountSupply={local.serverAccountSupply}
    useConnectorIds={local.inventory?.useConnectorIds === true}
    target={dialog.target} attachMethod={dialog.attachMethod} quotaOnly={dialog.quotaOnly} takeInitialTab={dialog.takeInitialTab}
    methods={local.signInMethods} onClose={close} onComplete={connected} />;
  if (local.credentials && dialog?.kind === "notes") return <LocalAccountNotes key={dialog.target.id} csrf={csrf} account={dialog.target} onClose={close} />;
  if (!local.serverAccountSupply && dialog?.kind === "proxy") return <LocalAccountProxy key={dialog.target.id} account={dialog.target} local={local} close={close} />;
  if (dialog?.kind === "member") return <LocalAccountMemberEditor key={dialog.target.id} account={dialog.target}
    focusCost={!!dialog.focusCost} local={local} close={() => { local.clearWriteFailure(); close(); }} />;
  if (dialog?.kind === "status") return <LocalAccountStatusDialog name={dialog.target.label}
    detail={dialog.detail} focusFallback={dialog.focusFallback} close={close} />;
  if (local.allowTransfer && dialog?.kind === "export") {
    const ids = new Set(dialog.ids);
    return <LocalAccountExport csrf={csrf}
      accounts={(local.inventory?.items ?? []).filter(account => !local.unavailable && account.exportable && ids.has(account.id))}
      onClose={close} />;
  }
  return null;
}
