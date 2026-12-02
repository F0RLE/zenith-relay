import { FolderOpen, Loader2 } from "lucide-react";
import { useTranslation } from "react-i18next";
import type { AccountImportProgress, ConfirmAccountImportResponse, ImportSession } from "../../../api/types";

export function ImportSource({ content, onContent, onFiles }: {
  content: string; onContent: (value: string) => void; onFiles: () => void;
}) {
  const { t } = useTranslation();
  return <div className="transfer-body import-start" data-import-file-target>
    <button type="button" className="transfer-file-source" onClick={onFiles} aria-label={t("accounts.chooseImportFiles")}>
      <FolderOpen aria-hidden />
      <span><strong>{t("accounts.chooseImportFiles")}</strong><small>{t("accounts.importFileHint")}</small></span>
    </button>
    <label className="relay-field transfer-paste">
      <span>{t("accounts.orPaste")}</span>
      <textarea value={content} aria-label={t("accounts.importData")} placeholder={t("accounts.importPlaceholder")}
        autoComplete="off" spellCheck={false} onChange={(event) => onContent(event.target.value)} />
    </label>
  </div>;
}

export function ImportActivity({ progress }: { progress?: AccountImportProgress | null }) {
  const { t } = useTranslation();
  if (!progress) return <div className="import-file-loading" role="status"><span><Loader2 className="spin" aria-hidden /></span>
    <strong>{t("accounts.readingImportFiles")}</strong></div>;
  return <div className="import-progress" role="status" aria-live="polite">
    <header><span><Loader2 className="spin" aria-hidden /></span>
      <div><strong>{t("accounts.importProgress", { completed: progress.completed, total: progress.total })}</strong>
        <small>{progress.currentLabel ? t("accounts.importCurrent", { name: progress.currentLabel }) : t("accounts.importProcessing")}</small>
      </div></header>
    <progress max={Math.max(1, progress.total)} value={progress.completed} />
    <p>{t("accounts.importProgressSummary", { succeeded: progress.succeeded, failed: progress.failed })}</p>
  </div>;
}

const failureKeys: Readonly<Record<string, string>> = {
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
  return <div role="alert" className="relay-form import-failure-summary">
    <strong>{t("accounts.importIncomplete")}</strong>
    <p>{t("accounts.importIncompleteHint", { count: failures.length })}</p>
    <ul className="import-failure-list">{failures.map(({ itemId, code, row }) => <li key={itemId}>
      <div><strong>{row?.label || t("accounts.importUnknownAccount")}</strong>
        <code data-relay-tooltip={t("accounts.importTechnicalCode")}>{code}</code></div>
      {row?.identity && <span>{row.identity}</span>}
      <p>{t(failureKeys[code] ?? "accounts.importFailureReasons.unknown")}</p>
    </li>)}</ul>
  </div>;
}
