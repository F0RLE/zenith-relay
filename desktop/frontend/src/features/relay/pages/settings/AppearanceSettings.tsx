import { Check, SlidersHorizontal } from "@shared/ui/Icons";
import { useTranslation } from "react-i18next";
import { LanguagePicker } from "@/i18n/LanguagePicker";
import { Dialog, SettingsGroup } from "@/features/relay/components/Ui";
import { useRelayState } from "@/features/relay/state/RelayStateProvider";

export function AppearanceSettings({ onClose }: { onClose?: () => void }) {
  const { t } = useTranslation();
  const { theme, setTheme } = useRelayState();
  const title = t("settings.appearance");
  const controls = <>
    <div className="settings-control-row settings-theme-row">
      <div><strong>{t("settings.theme")}</strong></div>
      <div className="settings-theme-options" role="group" aria-label={t("settings.theme")}>
        {(["system", "light", "dark"] as const).map((themeName) => (
          <button key={themeName} type="button" data-theme-choice={themeName} aria-pressed={theme === themeName}
            onClick={event => setTheme(themeName, event.currentTarget.querySelector(".theme-preview") ?? event.currentTarget)}>
            <span className="theme-preview" aria-hidden>
              <span className="theme-preview-sidebar" />
              <span className="theme-preview-page" />
              {theme === themeName ? <Check /> : null}
            </span>
            <span>{t(`settings.themes.${themeName}`)}</span>
          </button>
        ))}
      </div>
    </div>
    <div className="settings-control-row">
      <div><strong>{t("settings.language")}</strong></div>
      <LanguagePicker />
    </div>
  </>;
  return onClose
    ? <Dialog className="appearance-dialog" title={title} onClose={onClose}>{controls}</Dialog>
    : <SettingsGroup icon={<SlidersHorizontal aria-hidden />} title={title}>{controls}</SettingsGroup>;
}
