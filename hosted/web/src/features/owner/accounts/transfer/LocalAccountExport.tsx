import { useId, useRef, useState } from "react";
import {
  AccountExportFooter, AccountExportPassword, AccountExportSelection, AccountExportSettings,
  exportPasswordReady,
} from "@shared/accounts/transfer/AccountExportWorkspace";
import { TransferOption } from "@shared/accounts/transfer/AccountTransferOption";
import { accountSignInMethods } from "@shared/accounts/sign-in/accountSignInMethods";
import { rowsInScope } from "@shared/collections/collectionHelpers";
import { useIdSelection } from "@shared/hooks/useIdSelection";
import { accountExportLimit, exportLocalAccounts, type LocalAccount } from "@/api/accounts/localAccounts";
import { Dialog } from "@/components/Dialog";
import { downloadBlob } from "@/components/downloadBlob";
import { Download } from "@/components/Icons";
import { useLocale } from "@/i18n/LocaleProvider";
import { FailureNotice } from "@shared/ui/FailureNotice";

export function LocalAccountExport({ csrf, accounts, onClose }: {
  csrf: string; accounts: readonly LocalAccount[]; onClose: () => void;
}) {
  const { t, locale } = useLocale();
  const formId = useId();
  const pending = useRef(false);
  const { selectedIds: selected, setInScope } = useIdSelection(() => accounts.map(account => account.id));
  const [password, setPassword] = useState("");
  const [includeNotes, setIncludeNotes] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState(false);
  const chosen = rowsInScope(accounts, selected, account => account.id);
  const valid = chosen.length > 0 && chosen.length <= accountExportLimit && exportPasswordReady(password);
  const close = () => { if (!pending.current) onClose(); };

  async function download() {
    if (!valid || pending.current) return;
    pending.current = true;
    setBusy(true);
    setError(false);
    try {
      const file = await exportLocalAccounts(csrf, chosen.map(account => account.id), password, includeNotes);
      downloadBlob(file, "zenith.json.age");
      onClose();
    } catch {
      setError(true);
    } finally {
      pending.current = false;
      setBusy(false);
    }
  }

  return <Dialog className="account-export-dialog" title={t("localAccounts.exportTitle")} onClose={close} dismissible={!busy}
    footer={<AccountExportFooter
      cancel={<button type="button" className="button quiet-button account-export-cancel" disabled={busy} onClick={close}>{t("common.cancel")}</button>}
      download={<button type="submit" form={formId} className="relay-button primary account-export-download"
        disabled={busy || !valid} aria-busy={busy || undefined}>
        <Download aria-hidden="true" />{t("localAccounts.downloadProtected")}
      </button>}
    />}>
    <form id={formId} className="account-export-workspace" onSubmit={event => { event.preventDefault(); void download(); }}>
      <AccountExportSelection selected={selected} disabled={busy}
        groups={accounts.map(account => ({
          id: account.id, label: account.label, selectLabel: t("connections.select", { name: account.label }),
          methods: [{ id: account.id, label: accountSignInMethods[account.method], selectable: true }],
        }))}
        labels={{
          region: t("connections.accounts"), heading: t("connections.accounts"), selectAll: t("connections.selectAll"),
          empty: t("localAccounts.exportEmpty"),
          count: (count, total) => t("localAccounts.exportSelection", {
            selected: count.toLocaleString(locale), total: total.toLocaleString(locale),
          }),
        }}
        onChange={(ids, enabled) => { setInScope(ids, enabled); setError(false); }} />
      {accounts.length > 0 && <AccountExportSettings label={t("localAccounts.exportFormat")} value={<strong>{t("localAccounts.exportFormatZenith")}</strong>}>
        <TransferOption label={t("localAccounts.exportNotes")} hint={t("localAccounts.exportNotesHint")} revealHint
          disabled={busy} checked={includeNotes} onChange={value => { setIncludeNotes(value); setError(false); }} />
        <AccountExportPassword label={t("localAccounts.filePassword")} hint={t("localAccounts.passwordHint")}
          value={password} disabled={busy} onChange={value => { setPassword(value); setError(false); }} />
      </AccountExportSettings>}
      {error && <FailureNotice message={t("localAccounts.exportFailed")} />}
    </form>
  </Dialog>;
}
