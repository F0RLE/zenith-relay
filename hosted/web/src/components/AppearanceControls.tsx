import { locales, resolveLocale } from "../i18n/catalog";
import { useLocale } from "../i18n/LocaleProvider";
import { languageCode } from "../i18n/registry";
import { OptionMenu } from "./OptionMenu";
import { ThemeIcon } from "./ThemeIcon";
import type { useTheme } from "./useTheme";
import "./language-switcher.css";

const options = locales.map(({ code, label }) => ({ value: code, label, lang: code, shortLabel: languageCode(code) }));

export function AppearanceControls({ theme, toggleTheme, workspace, ...menu }: Pick<ReturnType<typeof useTheme>, "theme" | "toggleTheme"> & {
  workspace?: boolean;
  open?: boolean;
  onOpenChange?: (open: boolean) => void;
  keepClear?: string;
}) {
  const { locale, setLocale, t } = useLocale();
  const label = t(theme === "light" ? "theme.dark" : "theme.light");
  return <>
    <OptionMenu {...menu} label={t("language.label")} value={locale} options={options}
      onChange={value => setLocale(resolveLocale(value))} compact placement="below"
      className="language-switcher" triggerClassName="language-trigger" listClassName="language-menu relay-language-rows" />
    <button type="button" className={workspace ? "icon-button" : "key-button key-secondary key-icon"}
      data-theme-toggle aria-label={label} data-relay-tooltip={workspace ? label : undefined} onClick={toggleTheme}>
      <ThemeIcon theme={theme} />
    </button>
  </>;
}
