import { ClipboardPaste, FolderOpen, Loader } from "@shared/ui/Icons";
import { useTranslation } from "react-i18next";
import { FailureNotice } from "@shared/ui/FailureNotice";
import type { AccountImportProgress, ConfirmAccountImportResponse, ImportSession } from "@/features/relay/api/types";

export function ImportSource({ menu = false, onSelect }: {
  menu?: boolean; onSelect: (source: "files" | "paste") => void;
}) {
  const { t } = useTranslation();
  return <>
    <button type="button" role={menu ? "menuitem" : undefined} className="relay-popover-item"
      aria-description={t("accounts.importFileHint")} onClick={() => onSelect("files")}>
      <FolderOpen aria-hidden /><span>{t("accounts.chooseImportFiles")}</span>
    </button>
    <button type="button" role={menu ? "menuitem" : undefined} className="relay-popover-item"
      onClick={() => onSelect("paste")}>
      <ClipboardPaste aria-hidden /><span>{t("accounts.pasteText")}</span>
    </button>
  </>;
}

export function ImportPaste({ content, onContent }: {
  content: string; onContent: (value: string) => void;
}) {
  const { t } = useTranslation();
  return <div className="transfer-body import-start" data-import-file-target>
    <label className="relay-field transfer-paste">
      <span>{t("accounts.importData")}</span>
      <textarea autoFocus value={content} placeholder={t("accounts.importPlaceholder")}
        autoComplete="off" spellCheck={false} onChange={(event) => onContent(event.target.value)} />
    </label>
  </div>;
}

export function ImportActivity({ progress }: { progress?: AccountImportProgress | null }) {
  const { t } = useTranslation();
  if (!progress) return <div className="import-file-loading" role="status"><span><Loader className="spin" /></span>
    <strong>{t("accounts.readingImportFiles")}</strong></div>;
  return <div className="import-progress" role="status" aria-live="polite">
    <header><span><Loader className="spin" /></span>
      <div><strong>{t("accounts.importProgress", { completed: progress.completed, total: progress.total })}</strong>
        <small>{progress.currentLabel ? t("accounts.importCurrent", { name: progress.currentLabel }) : t("accounts.importProcessing")}</small>
      </div></header>
    <progress max={Math.max(1, progress.total)} value={progress.completed} />
    <p>{t("accounts.importProgressSummary", { succeeded: progress.succeeded, failed: progress.failed })}</p>
  </div>;
}

const failureKeys: Readonly<Record<string, string>> = {
  account_changed: "accounts.importFailureReasons.accountChanged",
  provider_account_id_missing: "accounts.importFailureReasons.providerAccountIdMissing",
  provider_account_lookup_failed: "accounts.importFailureReasons.providerAccountLookupFailed",
  access_token_rejected: "accounts.importFailureReasons.accessTokenRejected",
  account_profile_rate_limited: "accounts.importFailureReasons.accountProfileRateLimited",
  models_http_status: "accounts.importFailureReasons.modelsHttpStatus",
  models_endpoint_not_found: "accounts.errors.modelsEndpointNotFound",
  models_forbidden: "accounts.importFailureReasons.modelsForbidden",
  duplicate_item: "accounts.importIssues.duplicate_item",
};

export function importFailures(result: ConfirmAccountImportResponse, session: ImportSession) {
  const rows = new Map(session.preview.rows.map((row) => [row.itemId, row]));
  return result.results.filter((item) => item.status === "failed").map((item) => ({
    itemId: item.itemId, code: item.error?.code ?? "unknown", row: rows.get(item.itemId),
  }));
}

export function ImportFailures({ failures }: { failures: ReturnType<typeof importFailures> }) {
  const { t } = useTranslation();
  return <FailureNotice title={t("accounts.importIncomplete")} message={<>
    {t("accounts.importIncompleteHint", { count: failures.length })}
    <ul className="import-failure-list">{failures.map(({ itemId, code, row }) => <li key={itemId}>
      <strong>{row?.label || t("accounts.importUnknownAccount")}</strong>
      {row?.identity && <span>{row.identity}</span>}
      <p>{t(Object.hasOwn(failureKeys, code) ? failureKeys[code]! : "accounts.importFailureReasons.unknown")}</p>
    </li>)}</ul>
  </>} />;
}
