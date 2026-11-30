import { useRef, useState } from "react";
import { Copy, Download } from "lucide-react";
import { useTranslation } from "react-i18next";
import { relayCommands } from "../../api/commands";
import { Button, Dialog, copyText } from "../../components/Ui";
import { useRelayState } from "../../state/RelayStateProvider";
import { OPERATION_CANCELLED } from "../../state/relayOperationModel";

type Destination = "copy" | "file";

export function ProxyExportDialog({ proxyIds, onClose }: { proxyIds: string[]; onClose: () => void }) {
  const { t } = useTranslation();
  const { perform, busy } = useRelayState();
  const [failure, setFailure] = useState<Destination>();
  const inFlight = useRef(false);
  function close() { if (!inFlight.current) onClose(); }

  async function run(destination: Destination) {
    if (inFlight.current || busy) return;
    inFlight.current = true;
    setFailure(undefined);
    try {
      const done = await perform(`proxy-export-${destination}`, async () => {
        if (destination === "copy") {
          await copyText(await relayCommands.exportProxyPoolText(proxyIds));
        } else if (!await relayCommands.exportProxyPool(proxyIds)) {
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

  return <Dialog className="proxy-export-dialog" title={t("proxies.exportTitle")} titleIcon={<Download aria-hidden />} onClose={close} footer={<>
    <Button variant="secondary" icon={<Copy aria-hidden />} disabled={Boolean(busy)}
      busy={busy === "proxy-export-copy"} onClick={() => void run("copy")}>{t("common.copy")}</Button>
    <Button variant="primary" icon={<Download aria-hidden />} disabled={Boolean(busy)}
      busy={busy === "proxy-export-file"} onClick={() => void run("file")}>{t("proxies.saveExport")}</Button>
  </>}>
    <p className="confirm-dialog-message">{t("proxies.exportConfirm", { count: proxyIds.length })}</p>
    {failure && <p className="error-text" role="alert">{t(failure === "copy" ? "common.copyFailed" : "proxies.exportFailed")}</p>}
  </Dialog>;
}
