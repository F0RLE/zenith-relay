import { useEffect, useId, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { relayCommands, type LocalNetworkAccess } from "@/features/relay/api/commands";
import { CopyButton, ToggleSwitch, useConfirm } from "@/features/relay/components/Ui";
import { useRelayState } from "@/features/relay/state/RelayStateProvider";
import { GatewayKeyField } from "./GatewayKeyField";

export function NetworkAccessControl({ port, running }: { port: string; running: boolean }) {
  const { t } = useTranslation();
  const { busy, perform } = useRelayState();
  const confirm = useConfirm();
  const controlId = useId();
  const [access, setAccess] = useState<LocalNetworkAccess | null>(null);
  const [failed, setFailed] = useState(false);
  const accessRevision = useRef(0);
  const sharingWritePending = useRef(false);
  // A reopened dialog must not read a provisional network setting during restart.
  const awaitingCommit = !access && busy === "network-access";
  useEffect(() => setAccess(null), [port]);
  useEffect(() => {
    if (awaitingCommit) return;
    const controller = new AbortController();
    const { signal } = controller;
    let pending = false;
    const refresh = async () => {
      if (signal.aborted || pending || sharingWritePending.current || document.hidden) return;
      pending = true;
      const revision = accessRevision.current;
      try {
        const next = await relayCommands.localNetworkAccess();
        if (!signal.aborted && revision === accessRevision.current) { setAccess(next); setFailed(false); }
      } catch {
        if (!signal.aborted && revision === accessRevision.current) { setAccess(null); setFailed(true); }
      } finally { pending = false; }
    };
    void refresh();
    const interval = window.setInterval(refresh, 15_000);
    window.addEventListener("focus", refresh, { signal });
    window.addEventListener("online", refresh, { signal });
    document.addEventListener("visibilitychange", refresh, { signal });
    return () => {
      controller.abort();
      window.clearInterval(interval);
    };
  }, [port, running, awaitingCommit]);

  const update = async (enabled: boolean) => {
    if (!access || busy) return;
    if ((enabled || running) && !await confirm(t(enabled ? "network.enableConfirm" : "network.restartConfirm"), {
      title: t("network.title"), confirmLabel: t(enabled ? "common.enable" : "common.disable"),
    })) return;
    await perform("network-access", async () => {
      // Pause only this setting's transaction, not unrelated interface actions.
      sharingWritePending.current = true;
      accessRevision.current += 1;
      try {
        const next = await relayCommands.setLocalNetworkAccess(enabled, access.enabled);
        setAccess(next);
        setFailed(false);
      } finally {
        sharingWritePending.current = false;
      }
    }, "feedback.saved", { backgroundRefresh: true });
  };

  return <section className="gateway-network-access" aria-label={t("network.title")}>
    <div className="relay-toggle-setting">
      <label htmlFor={controlId}>
        <strong>{t("network.title")}</strong>
        <span id={`${controlId}-description`} aria-busy={!access && !failed}>{failed ? t("network.loadFailed") : access ? t(access.enabled ? "network.sharedHint" : "network.localHint") : null}</span>
      </label>
      <ToggleSwitch id={controlId} label={t("network.title")} aria-describedby={`${controlId}-description`}
        checked={access?.enabled ?? false} disabled={!access || Boolean(busy)} onChange={(enabled) => void update(enabled)} />
    </div>
    {access?.enabled ? <div className="gateway-network-details">
      <div className="gateway-api-fields">
        <div className="gateway-api-field">
          <h3>{t("network.address")}</h3>
          {access.addresses.length ? access.addresses.map(({ interface: name, baseUrl }) => <div className="gateway-api-value" key={`${name}:${baseUrl}`}>
            <CopyButton value={baseUrl} label={`${t("gateway.copyEndpoint")}: ${name}`}>
              <small>{name}</small><code className="gateway-api-address">{baseUrl}</code>
            </CopyButton>
          </div>) : <p>{t("network.addressUnavailable")}</p>}
        </div>
        <GatewayKeyField network />
      </div>
      <p>{t("network.securityHint")}</p>
    </div> : null}
  </section>;
}
