import { useCallback, useEffect, useRef, useState, type ReactNode } from "react";
import { CircleAlert, Server } from "lucide-react";
import { useTranslation } from "react-i18next";
import { forgetPairing, getPairing, preparePairing, readAccess, readConnections } from "../../api/hostedDevice";
import type { HostedDeviceReview, HostedReadScope } from "../../api/types/hostedDevice";
import { Button, EmptyState } from "../../components/Ui";
import { useRelayState } from "../../state/RelayStateProvider";
import { HostedDataPage, HostedPageFrame } from "./HostedDataPage";
import { HostedSettings } from "./HostedSettings";
import { HostedSourceCopy } from "./HostedSourceCopy";
import { hostedErrorKey } from "./hostedErrors";
import "./hosted-server.css";

const scopeByView = { overview: "overview.read", usage: "usage.read" } as const;
export type HostedGrant = { expires: number; scopes: HostedReadScope[] };
type DeviceAction = "prepare" | "check" | "forget";

export function HostedServerPage({ children, grant, onGrantChange }: {
  children?: ReactNode;
  grant: HostedGrant | undefined;
  onGrantChange: (grant: HostedGrant | undefined) => void;
}) {
  const { t } = useTranslation();
  const { page: activePage, setPage } = useRelayState();
  const [device, setDevice] = useState<HostedDeviceReview | null>();
  const [error, setError] = useState<unknown>();
  const [action, setAction] = useState<DeviceAction>();
  const [restore, setRestore] = useState(0);
  const running = useRef(false);
  const mounted = useRef(false);
  const page = activePage === "integrations" || activePage === "profiles" ? "overview" : activePage;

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
      setError(undefined);
      setRestore(n => n + 1);
    } else if (cause === "device_not_authorized" || cause === "device_storage_unavailable") {
      onGrantChange(undefined);
      setError(cause);
    }
  }, [onGrantChange]);
  const dismissError = useCallback(() => setError(undefined), []);

  useEffect(() => {
    if (!grant) return;
    const expire = () => { if (grant.expires <= Date.now()) readFailed("device_not_authorized"); };
    const timer = window.setTimeout(expire, Math.min(2_147_483_647, Math.max(0, grant.expires - Date.now())));
    document.addEventListener("visibilitychange", expire);
    return () => { window.clearTimeout(timer); document.removeEventListener("visibilitychange", expire); };
  }, [grant, readFailed]);

  async function run(next: DeviceAction, invitation?: string) {
    if (running.current) return;
    running.current = true;
    setAction(next);
    setError(undefined);
    try {
      if (next === "prepare" && device === null && invitation) {
        const saved = await preparePairing(invitation);
        if (mounted.current) setDevice(saved);
      } else if (device && next === "forget") {
        await forgetPairing(device.invitation);
        if (!mounted.current) return;
        setDevice(null);
        onGrantChange(undefined);
      } else if (device && next === "check") {
        const access = await readAccess(device.invitation);
        if (!mounted.current) return;
        // Earlier servers have a connections-only grant and no access endpoint.
        const expiry = (access ?? await readConnections(device.invitation)).expires_at_s * 1000;
        if (!mounted.current) return;
        if (expiry <= Date.now()) throw "device_not_authorized";
        onGrantChange({ expires: expiry, scopes: access?.result ?? [] });
      }
    } catch (cause) {
      if (!mounted.current) return;
      if (next === "check") onGrantChange(undefined);
      if (cause === "device_target_changed") readFailed(cause);
      else setError(cause);
    } finally {
      running.current = false;
      if (mounted.current) setAction(undefined);
    }
  }

  const access = grant && grant.expires > Date.now() ? grant : undefined;
  if (page === "help") return children;
  if (page === "settings") return <HostedSettings device={device} expires={access?.expires} error={error} action={action}
    onPrepare={invitation => void run("prepare", invitation)} onCheck={() => void run("check")} onForget={() => void run("forget")}
    onRetry={() => { dismissError(); setRestore(n => n + 1); }} onCopyRecovered={dismissError} />;

  if (!device || !access) return <section className="hosted-connect">
    {device === undefined && !error ? <p role="status">{t("common.loading")}</p> : <div className="hosted-connect-prompt">
      {error ? <CircleAlert aria-hidden /> : <Server aria-hidden />}
      <h1><span role={error ? "alert" : undefined}>{t(error ? hostedErrorKey(error) : "hosted.pairFirst")}</span></h1>
      <Button variant="primary" onClick={() => setPage("settings")}>{t("hosted.openSettings")}</Button>
    </div>}
  </section>;
  const scope = page === "overview" || page === "usage" ? scopeByView[page] : null;
  const origin = device.destination.origin;
  if (scope && !access.scopes.includes(scope)) return <HostedPageFrame page={page} origin={origin}>
    <EmptyState title={t("hosted.scopeMissing")} action={<Button onClick={() => setPage("settings")}>{t("hosted.openSettings")}</Button>} />
  </HostedPageFrame>;
  return <HostedDataPage key={`${device.invitation}:${page}`} page={page} device={device} expires={access.expires} onReadFailure={readFailed}>
    {page === "connections" && origin.startsWith("https://") && <HostedSourceCopy invitation={device.invitation} />}
  </HostedDataPage>;
}
