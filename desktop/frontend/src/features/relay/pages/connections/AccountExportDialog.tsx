import { useEffect, useMemo, useRef, useState } from "react";
import { CircleAlert, Copy, Download, FileJson, LockKeyhole } from "lucide-react";
import { useTranslation } from "react-i18next";
import { relayCommands } from "../../api/commands";
import type { AccountExportFormat } from "../../api/types";
import { Button, Dialog, OptionMenu, copyText } from "../../components/Ui";
import { useRelayState } from "../../state/RelayStateProvider";
import { OPERATION_CANCELLED } from "../../state/relayOperationModel";
import { ExportContents } from "./transfer/ExportContents";
import { ExportNote } from "./transfer/ExportNote";
import { TransferOption } from "./transfer/TransferControls";
import { compatibleFormats, exportGroups, maxExportConnections } from "./transfer/transferModel";

export function AccountExportDialog({ accountIds, onClose }: { accountIds: string[]; onClose: () => void }) {
  const { t } = useTranslation();
  const { runtime, perform, busy } = useRelayState();
  const groups = useMemo(() => exportGroups(accountIds, runtime?.accounts ?? []), [accountIds, runtime?.accounts]);
  const [checked, setChecked] = useState(() => {
    const initial = new Set(accountIds);
    return new Set(groups.flatMap(({ connections }) => connections.filter((c) => c.secretAvailable && initial.has(c.id)).map((c) => c.id)));
  });
  const [format, setFormat] = useState<AccountExportFormat>("zenith");
  const [proxyConsent, setProxyConsent] = useState<string | null>(null);
  const [description, setDescription] = useState("");
  const [protectedFile, setProtectedFile] = useState(false);
  const [filePassword, setFilePassword] = useState("");
  const inFlight = useRef(false);
  const selected = groups.flatMap(({ connections }) => connections.filter((c) => c.secretAvailable && checked.has(c.id)));
  const formats = compatibleFormats(selected);
  const overLimit = selected.length > maxExportConnections;
  const target = formats.find(({ value }) => value === format) ?? formats[0];
  const zenith = target?.value === "zenith";
  const locked = zenith && protectedFile;
  const passwordReady = !locked || ([...filePassword.trim()].length >= 12 && new TextEncoder().encode(filePassword).length <= 1024);
  useEffect(() => { if (!zenith) { setProtectedFile(false); setFilePassword(""); } }, [zenith]);
  const offerProxies = (zenith || target?.value === "cpa")
    && selected.some((c) => c.proxyMode === "account" || c.proxyMode === "common");
  const scope = JSON.stringify([target?.value, selected.map((c) => [c.id, c.proxyMode, c.proxyId])]);
  const includeProxies = offerProxies && proxyConsent === scope;
  useEffect(() => {
    if (format !== (target?.value ?? "zenith")) setFormat("zenith");
    if (!offerProxies || (proxyConsent !== null && proxyConsent !== scope)) setProxyConsent(null);
  }, [format, target?.value, offerProxies, proxyConsent, scope]);
  const changeSelection = (ids: string[], enabled: boolean) => {
    setChecked((previous) => {
      const next = new Set(previous);
      for (const id of ids) { if (enabled) next.add(id); else next.delete(id); }
      return next;
    });
    setProxyConsent(null);
  };
  const run = async (destination: "copy" | "download") => {
    if (!target || overLimit || busy || inFlight.current || !passwordReady || (locked && destination === "copy")) return;
    inFlight.current = true;
    try {
      const ok = await perform(`account-export-${destination}`, async () => {
        const result = await relayCommands.exportLocalAccounts({
          accountIds: selected.map((c) => c.id), format: target.value, destination,
          ...(includeProxies ? { includeProxies: true } : {}),
          ...(locked ? { filePassword } : {}),
          ...(zenith && description.trim() ? { description } : {}),
        });
        if (destination === "download" && !result.path) return OPERATION_CANCELLED;
        if (destination === "copy") {
          if (!result.content) throw new Error("account export content is missing");
          await copyText(result.content);
        }
        return undefined;
      }, destination === "copy" ? "feedback.accountExportCopied" : "feedback.accountExportDownloaded", { skipRefresh: true });
      if (ok) onClose();
    } finally {
      inFlight.current = false;
    }
  };
  const hasSiwc = selected.some((account) => account.oauthClientKind === "siwc");
  return <Dialog className="account-transfer-dialog account-export-dialog" title={t("accounts.exportTitle")}
    titleIcon={<Download aria-hidden />} onClose={() => { if (!inFlight.current) onClose(); }}
    footer={<>
      {overLimit ? <p className="transfer-notice error-text" role="alert"><CircleAlert aria-hidden />{t("accounts.exportLimit", { max: maxExportConnections })}</p>
        : target && <p className="transfer-notice" role={hasSiwc ? "alert" : undefined}><LockKeyhole aria-hidden />
          <span>{t("accounts.exportPrivacy")}{hasSiwc && ` ${t("accounts.siwcExportNotice")}`}</span></p>}
      <div className="transfer-footer-actions">
      <Button variant="secondary" className="transfer-cancel" disabled={inFlight.current} onClick={onClose}>{t("common.cancel")}</Button>
      <Button variant="secondary" className="transfer-copy" aria-label={t("accounts.copyExport")} title={t("accounts.copyExport")}
        icon={<Copy aria-hidden />} disabled={!target || overLimit || locked || Boolean(busy)}
        busy={busy === "account-export-copy"} onClick={() => void run("copy")}>{t("accounts.copyExport")}</Button>
      <Button variant="primary" icon={<Download aria-hidden />} disabled={!target || overLimit || !passwordReady || Boolean(busy)}
        busy={busy === "account-export-download"} onClick={() => void run("download")}>{t(locked ? "accounts.downloadProtected" : "accounts.downloadExport")}</Button>
      </div>
    </>}>
    <div className="transfer-body">
      <ExportContents groups={groups} checked={checked} busy={Boolean(busy)} onChange={changeSelection} />
      {target ?
        <div className="transfer-settings">
          <div className="transfer-options">
            <div className="transfer-setting-line" data-relay-tooltip={t(`accounts.exportFormats.${target.value}`)}>
              {formats.length > 1 ? <>
                <span><FileJson aria-hidden />{t("accounts.exportFormat")}</span>
                <OptionMenu label={t("accounts.exportFormat")} value={target.value} options={formats} fitContent disabled={Boolean(busy)}
                  onChange={(value) => { setFormat(formats.find((option) => option.value === value)?.value ?? "zenith"); setProxyConsent(null); }} />
              </> : <span><FileJson aria-hidden /><span className="sr-only">{t("accounts.exportFormat")}: </span><span>{target.label}</span></span>}
            </div>
            {offerProxies && <TransferOption label={t("accounts.exportProxies")} hint={t("accounts.exportProxiesHint")} revealHint
              disabled={Boolean(busy)} checked={includeProxies} onChange={(enabled) => setProxyConsent(enabled ? scope : null)} />}
            {zenith && <TransferOption label={t("accounts.protectExport")} hint={t("accounts.filePasswordHint")}
              disabled={Boolean(busy)} checked={protectedFile} onChange={value => { setProtectedFile(value); setFilePassword(""); }} />}
          </div>
          {locked && <label className="relay-field"><span>{t("accounts.newFilePassword")}</span>
            <input type="password" autoComplete="new-password" maxLength={1024} value={filePassword} disabled={Boolean(busy)}
              onChange={event => setFilePassword(event.currentTarget.value)} /></label>}
          {zenith && <ExportNote value={description} onChange={setDescription} />}
        </div> : <p className="transfer-empty">{t("accounts.selectExportMethod")}</p>}
    </div>
  </Dialog>;
}
