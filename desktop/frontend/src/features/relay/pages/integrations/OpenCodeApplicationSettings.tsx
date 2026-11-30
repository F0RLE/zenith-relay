import { useTranslation } from "react-i18next";
import { ApplicationLaunchSettings } from "./ApplicationLaunchPath";
import { ApplicationProtocolControl } from "./ApplicationProtocolControl";

export function OpenCodeApplicationSettings() {
  const { t } = useTranslation();
  return <section className="gateway-tab-panel" role="tabpanel" aria-label={t("gateway.tabs.opencode")}>
    <ApplicationLaunchSettings application="opencode" />
    <div className="gateway-settings-panel">
      <ApplicationProtocolControl application="opencode" />
    </div>
  </section>;
}
