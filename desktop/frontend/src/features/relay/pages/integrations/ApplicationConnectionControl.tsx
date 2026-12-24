import { useEffect, type ReactNode } from "react";
import { Link, Loader } from "@shared/ui/Icons";
import { useTranslation } from "react-i18next";
import { relayCommands, type ConnectionProbe } from "@/features/relay/api/commands";
import type { LaunchApplication } from "@/features/relay/api/types";
import { IconButton, OptionMenu } from "@/features/relay/components/Ui";
import { useProxyPool } from "@/features/relay/hooks/useProxyPool";
import { useRelayState } from "@/features/relay/state/RelayStateProvider";
import { useApplicationSetting } from "./useApplicationSetting";
import { ApplicationProtocolControl } from "./ApplicationProtocolControl";

const common = "@common";

const color = (tone: string) => `var(--relay-${tone})`;
const probeColor = (probe: ConnectionProbe | null) => color(!probe ? "muted"
  : probe.reason === "ok" ? "success" : probe.reason === "unconfirmed" ? "warning" : "danger");

export function ApplicationConnectionSettings({ application, children }: { application: LaunchApplication; children?: ReactNode }) {
  const { t } = useTranslation();
  const { mode } = useRelayState();
  if (mode !== "local") return null;
  return <section className="application-settings-group">
    <h3>{t("integrations.connectionTitle")}</h3>
    <div className="application-setting-rows">
      <ApplicationConnectionControl application={application} />
      <ApplicationProtocolControl application={application} />
      {children}
    </div>
  </section>;
}

function ApplicationConnectionControl({ application }: { application: LaunchApplication }) {
  const { t } = useTranslation();
  const gateway = useRelayState().runtime?.gateway;
  const { pool, failed: poolFailed, load } = useProxyPool();
  const { setting, failure, saving, action, reload, saveSetting } = useApplicationSetting(
    application,
    relayCommands.getApplicationConnection,
  );

  useEffect(() => {
    window.addEventListener("focus", reload);
    return () => window.removeEventListener("focus", reload);
  }, [reload]);

  const selected = setting?.proxyId;
  const supported = setting?.nativeSupported || setting?.launchSupported;
  const usingCommon = selected === common;
  const commonAvailable = gateway?.commonProxyConfigured && gateway.commonProxyAvailable;
  const state = setting?.status ?? "default";
  const settingError = ["legacy", "changed", "not_saved", "unsupported"].includes(state);
  const update = (proxyId?: string | null) => {
    if (!setting || (proxyId === selected && !settingError)) return;
    const check = proxyId === undefined;
    void saveSetting(async () => ({
      ok: true,
      value: await (check
        ? relayCommands.checkApplicationConnection(application, setting.revision)
        : relayCommands.setApplicationConnection(application, proxyId, setting.revision)),
    }), check ? "check" : "save");
  };

  const connection = (key: string, fallback = "") => t(`integrations.connection.${key}`, { defaultValue: fallback });
  const missing = connection("connection_not_found");
  const loading = t("common.loading");
  const label = t("integrations.applicationConnection");
  const options = [{ value: "", label: connection("default") }];
  if (usingCommon || (setting?.launchSupported && commonAvailable)) {
    options.push({ value: common, label: t("proxies.useCommon") });
  }
  for (const { id, label, endpoint } of pool?.entries ?? []) {
    if (supported || id === selected) options.push({ value: id, label: label || endpoint });
  }
  const entry = pool?.entries.find(({ id }) => id === selected);
  const stored = selected && !usingCommon;
  if (stored && !entry) options.push({ value: selected, label: pool || poolFailed ? missing : loading });

  const problem = failure ? connection(failure.code || failure.phase, connection(failure.phase))
    : (usingCommon && !commonAvailable) || (stored && pool && !entry) ? missing
    : stored && poolFailed ? connection("load") : null;
  const pending = saving || (!problem && (!setting || !!stored && !pool));
  const eligible = selected && !problem && !settingError && !pending;
  const check = eligible ? setting?.check : undefined;
  const poolError = !check && (state === "saved" || state === "launch") && entry?.lastCheck?.errorCode;
  const tone = pending ? "warning" : problem || settingError || state === "tunnel_failed" || poolError ? "danger"
    : state === "tunnel" ? "success" : selected ? "warning" : "muted";
  const probe = (key: string) => t(`integrations.probe.${key}`);
  let statusText = pending ? action === "check" ? probe("pending") : loading
    : problem || (poolError ? t([`proxies.checkErrors.${poolError}`, "proxies.checkFailed"]) : connection(state));
  if (check) {
    const describe = ({ stage, reason, http }: ConnectionProbe) => {
      const prefix = stage === "https" || stage === "upgrade" ? "" : `${probe(stage)} · `;
      return prefix + probe(reason) + (http && reason !== "ok" ? ` (HTTP ${http})` : "");
    };
    statusText = [
      `HTTPS: ${describe(check.https)}`,
      check.websocket && `WebSocket: ${describe(check.websocket)}`,
      check.route === "tunnel" && probe("tunnel"),
      state === "tunnel_failed" && statusText,
    ].filter(Boolean).join("\n");
  } else if (eligible) {
    statusText += `\n${probe("hint")}`;
  }
  const retry = () => {
    if (eligible) update();
    else if (!pending && reload()) void load();
  };
  return <section className="gateway-setting-row" data-application-connection={application}>
    <header className="codex-feature-heading">
      <h4>{label}</h4>
      <IconButton className="application-connection-status" style={{ color: color(tone) }}
        label={`${t("integrations.connectionStatus")}: ${statusText}`} title={statusText}
        aria-busy={pending} aria-disabled={pending} showTooltipOnClick
        icon={pending ? <Loader className="spin" /> : <Link style={check && {
          stroke: probeColor(check.https),
          color: probeColor(check.websocket),
        }} />} onClick={retry} />
    </header>
    <OptionMenu className="field-option-menu" label={label} value={selected ?? ""} options={options}
      disabled={saving || selected === undefined || (!selected && (!supported || !options[1]))}
      onChange={value => update(value || null)} />
  </section>;
}
