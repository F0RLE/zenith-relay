import { Plug, UserRound } from "@shared/ui/Icons";
import { useMemo } from "react";
import { useTranslation } from "react-i18next";
import { accountPlanRows } from "@/features/relay/accountPlanModel";
import { useCodexPoolLogin } from "@/features/relay/hooks/useAccountSignIn";
import { isCodexOauthAccountEligible } from "@/features/relay/accountStatus";
import { Button, OptionMenu } from "@/features/relay/components/Ui";
import { CodexFeatureToggleControl } from "./CodexFeatureToggleControl";
import { CodexMemoryModelControl } from "./CodexMemoryModelControl";
import { useRelayState } from "@/features/relay/state/RelayStateProvider";
import { ApplicationConnectionSettings } from "./ApplicationConnectionControl";

export function ChatGPTApplicationSettings() {
  const { t } = useTranslation();
  const relay = useRelayState();
  const { runtime, busy, codexPoolOauthSelection: selection, setCodexPoolOauthSelection, mode } = relay;
  const login = useCodexPoolLogin(relay);
  const running = runtime?.gateway.running;
  const action = login.needsLogin ? "accounts.signInAgain" : "gateway.oauthBindingSwitch";
  const description = !running ? "gateway.oauthBindingStopped"
    : login.unavailable ? "gateway.oauthBindingUnavailable"
    : login.current ? "gateway.oauthBindingCurrentHint"
    : login.needsLogin ? "gateway.oauthBindingReauth"
    : selection === "none" ? "gateway.oauthBindingKey" : "gateway.oauthBindingDescription";
  const inventory = runtime?.accounts;
  const accounts = useMemo(() => {
    if (!inventory) return [];
    const eligible = inventory
      .filter(isCodexOauthAccountEligible)
      .sort((left, right) => left.label.localeCompare(right.label) || left.id.localeCompare(right.id));
    return accountPlanRows(eligible, inventory, t("common.unknown"));
  }, [inventory, t]);
  const accountOptions = [
    { value: "current", label: t("gateway.oauthBindingCurrent") },
    ...(login.unavailable ? [{ value: selection, label: t("gateway.oauthBindingUnavailable") }] : []),
    ...accounts.map(({ account, plan }) => ({
      value: account.id,
      label: `${account.label} · ${plan.label}`,
    })),
    { value: "none", label: t("gateway.oauthBindingNone") },
  ];

  return <div className="integration-chatgpt-settings">
    <section className="client-setup">
      <h3>{t("gateway.oauthBinding")}</h3>
      <div className="oauth-binding-settings">
        <OptionMenu className="field-option-menu" icon={<UserRound />} label={t("gateway.oauthBindingAccount")}
          value={selection} onChange={setCodexPoolOauthSelection} options={accountOptions} />
        <Button
          className="oauth-binding-switch"
          variant="primary"
          icon={<Plug />}
          busy={busy === "gateway-client-switch" || login.checking}
          disabled={!running || login.unavailable || login.checking}
          title={t(!running ? "pool.start" : login.unavailable ? description : login.needsLogin ? action : "gateway.oauthBindingSwitchHint")}
          onClick={() => void login.connect("gateway-client-switch", true)}
        >
          {t(action)}
        </Button>
      </div>
      <p>{t(description)}</p>
    </section>
    {mode === "local" ? <>
      <ApplicationConnectionSettings application="chatgpt">
        <CodexFeatureToggleControl feature="websockets" />
      </ApplicationConnectionSettings>
      <section className="application-settings-group">
        <h3>{t("integrations.memoryBackground")}</h3>
        <div className="application-setting-rows">
          <CodexMemoryModelControl stage="extraction" />
          <CodexMemoryModelControl stage="consolidation" />
          <CodexFeatureToggleControl feature="backgroundTasks" />
        </div>
      </section>
    </> : null}
  </div>;
}
