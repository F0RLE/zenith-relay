import { Globe } from "@shared/ui/Icons";
import { useSyncExternalStore } from "react";
import { useTranslation } from "react-i18next";
import { OptionMenu } from "../features/relay/components/ui/menus";
import { languages } from "./index";
import { locales, localeDefinition } from "./registry";

const options = locales.map(locale => ({
  value: locale.code, label: locale.nativeName, lang: locale.code,
  searchText: [locale.englishName, ...(locale.aliases ?? [])].join(" "),
}));

export function LanguagePicker({ compact = false }: { compact?: boolean }) {
  const { t } = useTranslation();
  const { system, selection, pending, failed } = useSyncExternalStore(languages.subscribe, languages.snapshot);
  const label = t("localization.system", { language: localeDefinition(system).nativeName });
  return <div className="relay-language-picker" aria-busy={pending}>
    <OptionMenu className="field-option-menu" icon={<Globe aria-hidden />} iconOnly={compact}
      listClassName="relay-language-options" label={t("settings.language")}
      value={selection} fitContent={compact} options={[{ value: "system", label }, ...options]}
      search={locales.length >= 7 ? { label: t("localization.search"), empty: t("localization.noMatches") } : undefined}
      onChange={code => void languages.change(code).catch(() => { /* The picker displays the error below. */ })} />
    {failed ? <small role="alert">{t("localization.loadFailed")}</small> : null}
  </div>;
}
