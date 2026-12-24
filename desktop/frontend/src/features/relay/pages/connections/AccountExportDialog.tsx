import { useEffect, useMemo, useRef, useState } from "react";
import { ChevronRight, Copy, Download, SlidersHorizontal } from "@shared/ui/Icons";
import { useTranslation } from "react-i18next";
import {
  AccountExportFooter, AccountExportPassword, AccountExportSettings,
  exportPasswordReady,
} from "@shared/accounts/transfer/AccountExportWorkspace";
import { useIdSelection } from "@shared/hooks/useIdSelection";
import { relayCommands } from "@/features/relay/api/commands";
import type { AccountExportFormat } from "@/features/relay/api/types";
import { ActionMenuItem, Button, Dialog, OptionMenu, copyText } from "@/features/relay/components/Ui";
import { focusWithoutTooltip } from "@/features/relay/components/ui/focus";
import { useRelayState } from "@/features/relay/state/RelayStateProvider";
import { useExportProtection } from "@/features/relay/hooks/useExportProtection";
import { OPERATION_CANCELLED } from "@/features/relay/state/relayOperationModel";
import { ExportContents } from "./transfer/ExportContents";
import { ExportNote } from "./transfer/ExportNote";
import { TransferDisclosure, TransferMenu, TransferOption } from "./transfer/TransferControls";
import { compatibleFormats, exportGroups, maxExportConnections } from "./transfer/transferModel";

export function AccountExportDialog({ accountIds, anchor, onClose }: {
  accountIds: string[]; anchor: HTMLElement; onClose: () => void;
}) {
  const { t } = useTranslation();
  const { runtime, perform, busy } = useRelayState();
  const { required } = useExportProtection();
  const strict = required !== false;
  const [advanced, setAdvanced] = useState(false);
  const groups = useMemo(() => exportGroups(accountIds, runtime?.accounts ?? []), [accountIds, runtime?.accounts]);
  const { selectedIds: checked, setInScope } = useIdSelection(() =>
    groups.flatMap(({ connections }) => connections.filter(c => c.secretAvailable).map(c => c.id)));
  const [format, setFormat] = useState<AccountExportFormat>("zenith");
  const [proxyConsent, setProxyConsent] = useState<string | null>(null);
  const [includeNotes, setIncludeNotes] = useState(false);
  const [description, setDescription] = useState("");
  const [protectedFile, setProtectedFile] = useState(false);
  const [filePassword, setFilePassword] = useState("");
  const inFlight = useRef(false);
  const selected = groups.flatMap(({ connections }) => connections.filter((c) => c.secretAvailable && checked.has(c.id)));
  const formats = compatibleFormats(selected).filter(option => !strict || option.value === "zenith");
  const overLimit = selected.length > maxExportConnections;
  const target = formats.find(({ value }) => value === format) ?? formats[0];
  const zenith = target?.value === "zenith";
  const locked = strict || (protectedFile && (zenith || !target));
  const passwordReady = !locked || exportPasswordReady(filePassword);
  const targetFormat = target?.value;
  useEffect(() => {
    if (targetFormat && targetFormat !== "zenith") { setProtectedFile(false); setFilePassword(""); }
  }, [targetFormat]);
  const offerProxies = (zenith || target?.value === "cpa")
    && selected.some((c) => c.proxyMode === "account" || c.proxyMode === "common");
  const scope = JSON.stringify([target?.value, selected.map((c) => [c.id, c.proxyMode, c.proxyId])]);
  const includeProxies = offerProxies && proxyConsent === scope;
  useEffect(() => {
    if (format !== (target?.value ?? "zenith")) setFormat("zenith");
    if (!offerProxies || (proxyConsent !== null && proxyConsent !== scope)) setProxyConsent(null);
  }, [format, target?.value, offerProxies, proxyConsent, scope]);
  const changeSelection = (ids: readonly string[], enabled: boolean) => {
    setInScope(ids, enabled);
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
          ...(includeNotes ? { includeNotes: true } : {}),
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
      if (ok) {
        if (!advanced) focusWithoutTooltip(anchor);
        onClose();
      }
    } finally {
      inFlight.current = false;
    }
  };
  const plainExportHint = !locked && target && !overLimit && !busy ? t("accounts.exportPrivacy") : undefined;
  const writing = busy === "account-export-copy" || busy === "account-export-download";
  const close = () => { if (!inFlight.current) onClose(); };
  if (required === null) return null;
  if (!advanced && !strict) {
    const incomplete = groups.length !== accountIds.length || selected.length !== checked.size
      || groups.some(group => group.connections.some(connection => !checked.has(connection.id)));
    const issue = overLimit ? t("accounts.exportLimit", { max: maxExportConnections })
      : !target ? t("accounts.noExportAccounts") : incomplete ? t("accounts.reviewExport") : null;
    return <TransferMenu anchor={anchor} label={t("accounts.exportTitle")} onClose={close}>
      {issue && <p className="transfer-menu-issue" role="status">{issue}</p>}
      <ActionMenuItem icon={<Download aria-hidden />} disabled={!!issue || !!busy} title={plainExportHint}
        aria-description={plainExportHint} onClick={() => void run("download")}>{t("accounts.downloadExport")}</ActionMenuItem>
      <ActionMenuItem icon={<Copy aria-hidden />} disabled={!!issue || !!busy} title={plainExportHint}
        aria-description={plainExportHint} onClick={() => void run("copy")}>{t("accounts.copyExport")}</ActionMenuItem>
      <div role="separator" />
      <ActionMenuItem icon={<SlidersHorizontal aria-hidden />} disabled={writing} aria-haspopup="dialog"
        className="transfer-menu-options" onClick={() => { focusWithoutTooltip(anchor); setAdvanced(true); }}>
        {t("accounts.transferOptions")}<small aria-hidden>{target?.label}<ChevronRight /></small>
      </ActionMenuItem>
    </TransferMenu>;
  }
  const passwordIssue = !passwordReady && t(filePassword.trim() ? "accounts.checkExportPassword" : "accounts.exportPasswordRequired");
  const preview = [
    target?.label, includeNotes && t("accounts.loginDetails"), includeProxies && t("proxies.storage"),
    locked && (passwordIssue || t("accounts.loginPassword")), zenith && description.trim() && t("accounts.exportDescriptionShort"),
  ].filter(Boolean).join(" · ");
  return <Dialog className="account-export-dialog" title={t("accounts.exportTitle")} dismissible={!writing} onClose={close}
    footer={<AccountExportFooter
      cancel={<Button variant="ghost" className="account-export-cancel" disabled={writing} onClick={close}>{t("common.cancel")}</Button>}
      copy={!locked && <Button variant="secondary" className="account-export-copy" icon={<Copy aria-hidden />}
        data-relay-tooltip={plainExportHint} aria-description={plainExportHint}
        disabled={!target || overLimit || Boolean(busy)} busy={busy === "account-export-copy"}
        onClick={() => void run("copy")}>{t("accounts.copyExport")}</Button>}
      download={<Button variant="primary" className="account-export-download" icon={<Download aria-hidden />}
        data-relay-tooltip={plainExportHint} aria-description={passwordIssue || plainExportHint}
        disabled={!target || overLimit || !passwordReady || Boolean(busy)} busy={busy === "account-export-download"}
        onClick={() => void run("download")}>{t(locked ? "accounts.downloadProtected" : "accounts.downloadExport")}</Button>}
    />}>
    <div className="account-export-workspace">
      <ExportContents groups={groups} checked={checked} busy={Boolean(busy)} onChange={changeSelection} />
      {strict && <AccountExportPassword label={t("accounts.newFilePassword")} value={filePassword}
        hint={t("accounts.filePasswordHint")} disabled={Boolean(busy)} onChange={setFilePassword} />}
      {overLimit && <p className="account-export-error" role="alert">{t("accounts.exportLimit", { max: maxExportConnections })}</p>}
      <TransferDisclosure label={t("accounts.exportAdvanced")} icon={<SlidersHorizontal aria-hidden />} preview={preview} hidden={!target}>
        {target && <AccountExportSettings label={t("accounts.exportFormat")} hint={t(`accounts.exportFormats.${target.value}`)}
          value={formats.length > 1
            ? <OptionMenu label={t("accounts.exportFormat")} value={target.value} options={formats} disabled={Boolean(busy)}
              onChange={value => { setFormat(formats.find(option => option.value === value)?.value ?? "zenith"); setProxyConsent(null); }} />
            : <strong>{target.label}</strong>}>
          <TransferOption asSwitch label={t("accounts.exportNotes")} hint={t("accounts.exportNotesHint")} revealHint
            disabled={Boolean(busy)} checked={includeNotes} onChange={setIncludeNotes} />
          {offerProxies && <TransferOption asSwitch label={t("accounts.exportProxies")} hint={t("accounts.exportProxiesHint")} revealHint
            disabled={Boolean(busy)} checked={includeProxies} onChange={enabled => setProxyConsent(enabled ? scope : null)} />}
          {zenith && !strict && <TransferOption asSwitch label={t("accounts.protectExport")} hint={t("accounts.filePasswordHint")}
            disabled={Boolean(busy)} checked={protectedFile} onChange={value => { setProtectedFile(value); setFilePassword(""); }} />}
          {zenith && !strict && <div className="transfer-reveal" hidden={!locked} inert={!locked}>
            <AccountExportPassword label={t("accounts.newFilePassword")} value={filePassword}
              disabled={!locked || Boolean(busy)} onChange={setFilePassword} />
          </div>}
        </AccountExportSettings>}
        {zenith && <ExportNote value={description} onChange={setDescription} />}
      </TransferDisclosure>
    </div>
  </Dialog>;
}
