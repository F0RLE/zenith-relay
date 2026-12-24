import { useLocale } from "@/i18n/LocaleProvider";
import { forgetReadsWithPrefix, useWorkspaceReads } from "@/features/app/WorkspaceReads";
import { DesktopPoolReview } from "./DesktopPoolReview";
import { DesktopSourceCopy } from "./DesktopSourceCopy";
import { desktopAccess } from "@/api/desktopAuthorization";
import { PairedDevices } from "./PairedDevices";
import { savedProxiesCacheKey } from "../proxies/SavedProxies";

export function OwnerDesktopAccess({ csrf, onChanged }: { csrf: string; onChanged: () => void }) {
  const { t } = useLocale();
  const reads = useWorkspaceReads();

  function refreshInventory() {
    forgetReadsWithPrefix(reads, "connections:api:");
    reads?.delete(savedProxiesCacheKey);
    reads?.delete("pool-pricing");
    onChanged();
  }

  return <section id="desktop-access" aria-label={t("connections.desktop")}>
    {location.protocol === "https:" && !desktopAccess()?.strict &&
      <DesktopSourceCopy csrf={csrf} onCommitted={refreshInventory} />}
    <DesktopPoolReview csrf={csrf} onApplied={refreshInventory} />
    <PairedDevices csrf={csrf} />
  </section>;
}
