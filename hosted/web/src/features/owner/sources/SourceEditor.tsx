import { useId, useState, type Dispatch, type ReactNode, type SetStateAction } from "react";
import { ApiProviderIdentity, ApiProviderSetup } from "@shared/sources/ApiProviderSetup";
import { providerDefaults, type ApiProviderKind } from "@shared/sources/apiProviderPresets";
import { qualifiedSourceEndpoint } from "@/api/connections/sourceIntake";
import { Dialog } from "@/components/Dialog";
import { useLocale } from "@/i18n/LocaleProvider";
import { validSourceConfiguration, type OwnerSourceConfiguration } from "./sourcePresentation";
import "./owner-source-editor.css";

const providerKeyPages = {
  openai: "https://platform.openai.com/api-keys",
  anthropic: "https://platform.claude.com/settings/keys",
  gemini: "https://aistudio.google.com/apikey",
} as const;
const providers = ["openai", "anthropic", "gemini", "custom"] as const satisfies readonly ApiProviderKind[];
type Provider = (typeof providers)[number];

type Intake = {
  keyField: (keyPage: string | undefined) => ReactNode;
  routeFields: ReactNode;
  onProviderChange: () => void;
  ready: boolean;
  busy: boolean;
  feedback: ReactNode;
};
type SourceFormProps = {
  intake: Intake; onSave: (configuration: OwnerSourceConfiguration) => void; onClose: () => void;
};

export function SourceEditor({ intake, onSave, onClose }: SourceFormProps) {
  const { t } = useLocale();
  const formId = useId();
  const [provider, setProvider] = useState<Provider>("custom");
  const [draft, setDraft] = useState<OwnerSourceConfiguration>({ name: "", baseUrl: "", wireApi: "responses" });
  const busy = intake.busy;
  const title = t("connections.addSource");
  const endpoint = qualifiedSourceEndpoint(draft.baseUrl);
  const valid = validSourceConfiguration(draft) && !!endpoint && intake.ready && !/\p{Cc}/u.test(draft.name);

  function select(next: Provider) {
    const { name, baseUrl, wireApi } = providerDefaults[next];
    intake.onProviderChange();
    setProvider(next);
    setDraft({
      name,
      baseUrl: next === "anthropic" ? `${baseUrl}/messages` : baseUrl,
      wireApi,
    });
  }

  return <Dialog className="owner-source-add-dialog" title={title} onClose={onClose} dismissible={!busy}
    footer={<div className="button-row owner-source-form-actions">
      <button type="button" className="button" disabled={busy} onClick={onClose}>{t("common.cancel")}</button>
      <button type="submit" form={formId} className="button primary-button" disabled={!valid || busy}>
        {busy ? t("sourceIntake.saving") : title}
      </button>
    </div>}>
    <form id={formId} className="owner-source-form" aria-busy={busy || undefined} onSubmit={event => {
      event.preventDefault();
      if (busy || !valid || !endpoint) return;
      onSave({ ...draft, baseUrl: endpoint });
    }}>
      <ApiProviderSetup provider={provider} providers={providers} disabled={busy} onSelect={select}
        pickerLabel={t("source.chooseProvider")} customLabel={t("source.customProvider")}>
        <SourceFields key={provider} draft={draft} setDraft={setDraft} busy={busy} fixedEndpoint={provider !== "custom"} />
        {intake.keyField(provider === "custom" ? undefined : providerKeyPages[provider])}
        {intake.routeFields}
      </ApiProviderSetup>
      {intake.feedback}
    </form>
  </Dialog>;
}

function SourceFields({ draft, setDraft, busy, fixedEndpoint }: {
  draft: OwnerSourceConfiguration; setDraft: Dispatch<SetStateAction<OwnerSourceConfiguration>>;
  busy: boolean; fixedEndpoint: boolean;
}) {
  const { t } = useLocale();
  const [touched, setTouched] = useState(false);
  const hintId = useId();
  const invalidEndpoint = touched && !qualifiedSourceEndpoint(draft.baseUrl);
  return <div className="owner-source-fields">
    <ApiProviderIdentity initialFocus
      name={{ label: t("common.name"), value: draft.name, disabled: busy, maxLength: 80,
        placeholder: t("source.namePlaceholder"),
        onChange: event => setDraft(value => ({ ...value, name: event.target.value })) }}
      endpoint={{ label: t("source.endpoint"), value: draft.baseUrl, disabled: busy, maxLength: 2048, readOnly: fixedEndpoint,
        placeholder: t("source.endpointPlaceholder"),
        "aria-invalid": invalidEndpoint || undefined, "aria-describedby": invalidEndpoint ? hintId : undefined,
        onBlur: () => setTouched(true), onChange: event => setDraft(value => ({ ...value, baseUrl: event.target.value })) }}
      feedback={invalidEndpoint && <p className="form-note source-form-error" id={hintId} role="alert">
        {t("sourceIntake.endpoint")}
      </p>} />
  </div>;
}
