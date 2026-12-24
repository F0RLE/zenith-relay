import { Loader } from "@shared/ui/Icons";
import { useCallback, useEffect, useRef, useState, type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { forgetPairing, getPairing, readAccess, readConnections } from "@/features/relay/api/hostedDevice";
import type { HostedDeviceReview, HostedReadScope } from "@/features/relay/api/types/hostedDevice";
import { Button, EmptyState } from "@/features/relay/components/Ui";
import { useRelayState } from "@/features/relay/state/RelayStateProvider";
import { HostedAdminPane } from "@/features/relay/shell/HostedAdminPane";
import type { HostedAdmin } from "@/features/relay/shell/useHostedAdmin";
import { HostedDataPage, HostedPageFrame, type HostedView } from "./HostedDataPage";
import { HostedConnection, type HostedPairingAction } from "./HostedConnection";
import { HostedSourceCopy } from "./HostedSourceCopy";
import "./hosted-server.css";

export { HostedAdminController } from "@/features/relay/shell/useHostedAdmin";

const scopeByView = { overview: "overview.read", usage: "usage.read" } as const;
export type HostedGrant = { expires: number; scopes: HostedReadScope[] };

export function HostedServerPage({ children, grant, onGrantChange, admin, showOwnerPane, showConnection,
  onOpenConnection, onOpenDevicePage, coverPane }: {
  children?: ReactNode;
  grant: HostedGrant | undefined;
  onGrantChange: (grant: HostedGrant | undefined) => void;
  admin: HostedAdmin | undefined;
  showOwnerPane: boolean;
  showConnection: boolean;
  onOpenConnection: () => void;
  onOpenDevicePage: (page: HostedView) => void;
  coverPane: boolean;
}) {
  const { t } = useTranslation();
  const { page: activePage } = useRelayState();
  const [device, setDevice] = useState<HostedDeviceReview | null>();
  const [error, setError] = useState<unknown>();
  const [expired, setExpired] = useState(false);
  const [action, setAction] = useState<HostedPairingAction>();
  const [restore, setRestore] = useState(0);
  const running = useRef(false);
  const mounted = useRef(false);
  const page = activePage === "overview" || activePage === "usage" || activePage === "pool" ? activePage : "connections";
  const connectionVisible = useRef(showConnection);
  useEffect(() => { connectionVisible.current = showConnection; }, [showConnection]);

  useEffect(() => {
    let current = true;
    mounted.current = true;
    void getPairing().then(saved => { if (current) { setDevice(saved); setError(undefined); } })
      .catch(() => { if (current) setError("device_storage_unavailable"); });
    return () => { current = false; mounted.current = false; };
  }, [restore]);

  const readFailed = useCallback((cause: unknown) => {
    if (cause === "device_target_changed") {
      onGrantChange(undefined);
      setDevice(undefined);
      setExpired(false);
      setError(undefined);
      setRestore(n => n + 1);
    } else if (cause === "device_access_expired") {
      onGrantChange(undefined);
      setExpired(true);
    } else if (cause === "device_not_authorized" || cause === "device_storage_unavailable") {
      onGrantChange(undefined);
      setError(cause);
    }
  }, [onGrantChange]);
  const dismissError = useCallback(() => setError(undefined), []);

  useEffect(() => {
    if (!grant) return;
    const expire = () => { if (grant.expires <= Date.now()) readFailed("device_access_expired"); };
    const timer = window.setTimeout(expire, Math.min(2_147_483_647, Math.max(0, grant.expires - Date.now())));
    document.addEventListener("visibilitychange", expire);
    return () => { window.clearTimeout(timer); document.removeEventListener("visibilitychange", expire); };
  }, [grant, readFailed]);

  async function run(next: HostedPairingAction) {
    if (running.current) return;
    running.current = true;
    setAction(next);
    setError(undefined);
    try {
      if (device && next === "forget") {
        await forgetPairing(device.invitation);
        if (!mounted.current) return;
        setDevice(null);
        setExpired(false);
        onGrantChange(undefined);
      } else if (device && next === "check") {
        const access = await readAccess(device.invitation);
        if (!mounted.current) return;
        // Earlier servers have a connections-only grant and no access endpoint.
        const expiry = (access ?? await readConnections(device.invitation)).expires_at_s * 1000;
        if (!mounted.current) return;
        if (expiry <= Date.now()) throw "device_access_expired";
        const scopes = access?.result ?? [];
        setExpired(false);
        onGrantChange({ expires: expiry, scopes });
        if ((!grant || grant.expires <= Date.now()) && connectionVisible.current) {
          onOpenDevicePage(scopes.includes("overview.read") ? "overview" : "connections");
        }
      }
    } catch (cause) {
      if (!mounted.current) return;
      if (next === "check") onGrantChange(undefined);
      if (cause === "device_target_changed" || cause === "device_access_expired") readFailed(cause);
      else setError(cause);
    } finally {
      running.current = false;
      if (mounted.current) setAction(undefined);
    }
  }

  const access = grant && grant.expires > Date.now() ? grant : undefined;
  const pairingError = error ?? (expired ? "device_access_expired" : undefined);
  if (showOwnerPane && admin?.id) return <div className="hosted-admin-content">
    {(admin.signInPage || admin.externalOrigin) && <div className="hosted-admin-external">
      {admin.signInPage && <Button variant="ghost" onClick={admin.cancelSignIn}>{t("common.back")}</Button>}
      <span dir="ltr">{admin.externalOrigin ?? admin.address}</span>
    </div>}
    <HostedAdminPane id={admin.id} hidden={coverPane} onError={admin.failPane} />
  </div>;
  if (!showConnection && activePage === "help") return children;
  if (showConnection || !device || !access) {
    if (!admin || admin.restoring) return <div className="hosted-connect">
      <div className="center-loading" role="status"><Loader className="spin" />{t("common.loading")}</div>
    </div>;
    return <HostedConnection device={device} admin={admin}
      expires={access?.expires ?? (expired ? null : undefined)} error={pairingError} action={action}
      coverPane={coverPane}
      onAction={request => void run(request)}
      onRetry={() => { dismissError(); setRestore(n => n + 1); }} onDismissError={dismissError} />;
  }
  const scope = page === "overview" || page === "usage" ? scopeByView[page] : null;
  const origin = device.destination.origin;
  if (scope && !access.scopes.includes(scope)) return <HostedPageFrame page={page} origin={origin}>
    <EmptyState title={t("hosted.scopeMissing")} action={<Button onClick={onOpenConnection}>{t("hosted.connection")}</Button>} />
  </HostedPageFrame>;
  return <HostedDataPage key={`${device.invitation}:${page}`} page={page} device={device} expires={access.expires} onReadFailure={readFailed}>
    {page === "connections" && origin.startsWith("https://") && <HostedSourceCopy invitation={device.invitation} />}
  </HostedDataPage>;
}
