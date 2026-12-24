import { useRef, useState } from "react";
import { Copy, Download } from "@shared/ui/Icons";
import { useTranslation } from "react-i18next";
import { FailureNotice } from "@shared/ui/FailureNotice";
import { AccountExportPassword, exportPasswordReady } from "@shared/accounts/transfer/AccountExportWorkspace";
import { TransferOption } from "@shared/accounts/transfer/AccountTransferOption";
import { useExportProtection } from "@/features/relay/hooks/useExportProtection";
import { relayCommands } from "@/features/relay/api/commands";
import { Button, Dialog, copyText } from "@/features/relay/components/Ui";
import { useRelayState } from "@/features/relay/state/RelayStateProvider";
import { OPERATION_CANCELLED } from "@/features/relay/state/relayOperationModel";

type Destination = "copy" | "file";

export function ProxyExportDialog({ proxyIds, onClose }: { proxyIds: string[]; onClose: () => void }) {
  const { t } = useTranslation();
  const { perform, busy } = useRelayState();
  const { required } = useExportProtection();
  const [protect, setProtect] = useState(false);
  const [password, setPassword] = useState("");
  const locked = required !== false || protect;
  const ready = !locked || exportPasswordReady(password);
  const [failure, setFailure] = useState<Destination>();
  const inFlight = useRef(false);
  function close() { if (!inFlight.current) onClose(); }

  async function run(destination: Destination) {
    if (inFlight.current || busy || !ready || (locked && destination === "copy")) return;
    inFlight.current = true;
    setFailure(undefined);
    try {
      const done = await perform(`proxy-export-${destination}`, async () => {
        if (destination === "copy") {
          await copyText(await relayCommands.exportProxyPoolText(proxyIds));
        } else if (!await relayCommands.exportProxyPool(proxyIds, locked ? password : undefined)) {
          return OPERATION_CANCELLED;
        }
        return undefined;
      }, destination === "copy" ? "feedback.copied" : "feedback.proxyExportSaved", {
        skipRefresh: true, reportError: false, onError: () => setFailure(destination),
      });
      if (done) onClose();
    } finally {
      inFlight.current = false;
    }
  }

  if (required === null) return null;
  return <Dialog className="proxy-export-dialog" title={t("proxies.exportTitle")} titleIcon={<Download aria-hidden />} onClose={close} footer={<>
    {!locked && <Button variant="secondary" icon={<Copy aria-hidden />} disabled={Boolean(busy)}
      busy={busy === "proxy-export-copy"} onClick={() => void run("copy")}>{t("common.copy")}</Button>}
    <Button variant="primary" icon={<Download aria-hidden />} disabled={!ready || Boolean(busy)}
      busy={busy === "proxy-export-file"} onClick={() => void run("file")}>{t(locked ? "accounts.downloadProtected" : "proxies.saveExport")}</Button>
  </>}>
    <div className="account-export-workspace">
      <p className="confirm-dialog-message">{t(locked ? "proxies.exportProtected" : "proxies.exportConfirm", { count: proxyIds.length })}</p>
      {!required && <TransferOption asSwitch label={t("accounts.protectExport")} hint={t("accounts.filePasswordHint")}
        disabled={Boolean(busy)} checked={protect} onChange={value => { setProtect(value); setPassword(""); }} />}
      {locked && <AccountExportPassword label={t("accounts.newFilePassword")} hint={t("accounts.filePasswordHint")}
        value={password} disabled={Boolean(busy)} onChange={setPassword} />}
    </div>
    {failure && <FailureNotice message={t(failure === "copy" ? "common.copyFailed" : "proxies.exportFailed")} />}
  </Dialog>;
}
