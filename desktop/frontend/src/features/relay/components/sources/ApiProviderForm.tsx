import type { ReactNode } from "react";
import { ExternalLink } from "@shared/ui/Icons";
import { useTranslation } from "react-i18next";
import { ApiProviderIdentity, ApiProviderSetup } from "@shared/sources/ApiProviderSetup";
import { openApiKeyPage } from "@/platform/desktop";
import { SecretField } from "../Ui";
import { providerOrder, selectApiProvider, type ApiProviderValue } from "./apiProviderModel";

export {
  apiProviderReady,
  apiProviderSourceInput,
  defaultApiProviderValue,
  type ApiProviderKind,
  type ApiProviderValue,
} from "./apiProviderModel";

export function ApiProviderForm({
  value,
  onChange,
  children,
}: {
  value: ApiProviderValue;
  onChange: (value: ApiProviderValue) => void;
  children?: ReactNode;
}) {
  const { t } = useTranslation();
  const keyPageProvider = value.kind === "custom" ? null : value.kind;

  return <ApiProviderSetup provider={value.kind} providers={providerOrder} pickerLabel={t("apiProviders.choose")} customLabel={t("apiProviders.custom")}
    onSelect={kind => onChange(selectApiProvider(value, kind))}>
      <div className="api-provider-identity">
        <ApiProviderIdentity name={{ label: t("common.name"), value: value.name, placeholder: t("apiProviders.namePlaceholder"),
          onChange: event => onChange({ ...value, name: event.currentTarget.value }) }}
          endpoint={{ label: t("sources.address"), value: value.baseUrl, placeholder: t("sources.addressPlaceholder"),
            onChange: event => onChange({ ...value, baseUrl: event.currentTarget.value }) }} />
      </div>
      <div className="api-provider-key-field">
        <SecretField
          label={t("sources.apiKey")}
          value={value.apiKey}
          onChange={(apiKey) => onChange({ ...value, apiKey })}
          labelAction={keyPageProvider
            ? <button type="button" className="api-key-link" onClick={() => void openApiKeyPage(keyPageProvider)}>
              <ExternalLink aria-hidden />
              {t("apiProviders.getKey")}
            </button>
            : undefined}
        />
      </div>
      {children}
  </ApiProviderSetup>;
}
