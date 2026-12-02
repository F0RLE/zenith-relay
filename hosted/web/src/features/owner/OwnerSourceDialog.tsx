import { useId, useState, type ReactNode } from "react";
import { qualifiedSourceEndpoint, qualifiedSourceWire } from "../../api/sourceIntake";
import { Dialog } from "../../components/Dialog";
import { OptionMenu } from "../../components/OptionMenu";
import { useLocale } from "../../i18n/LocaleProvider";
import type { MessageKey } from "../../i18n/types";
import type { CustomerModel } from "../models/model";
import { sourceEndpoint, sourceModelIds, sourceProtocolLabels, validSourceConfiguration, validSourceEndpoint } from "./sourcePresentation";
import { MemberEditorTabs, MemberModelActions, MemberModelList } from "./MemberModelControls";
import { useMemberModelDraft } from "./useMemberModelDraft";
import type { OwnerSourceConfiguration } from "./sourcePresentation";
import type { ConnectionAction, OwnerConnection } from "./model";
import "./owner-source-editor.css";

type Props = {
  connection?: OwnerConnection | undefined; catalogModels?: readonly CustomerModel[];
  change: (action: ConnectionAction) => void; onClose: () => void;
};

export function OwnerSourceDialog({ connection, catalogModels = [], change, onClose }: Props) {
  const [id] = useState(() => connection?.id ?? crypto.randomUUID());
  const onSave = (configuration: OwnerSourceConfiguration) => {
    change({ type: "saveSource", id, configuration });
    onClose();
  };
  if (connection) return <PreviewSourceEditor key={connection.id} connection={connection} catalogModels={catalogModels}
    change={change} onSave={onSave} onClose={onClose} />;
  return <SourceEditor onClose={onClose} onSave={onSave} />;
}

function PreviewSourceEditor({ connection, catalogModels, change, onSave, onClose }: {
  connection: OwnerConnection; catalogModels: readonly CustomerModel[];
  change: Props["change"]; onSave: (configuration: OwnerSourceConfiguration) => void; onClose: () => void;
}) {
  const { t } = useLocale();
  const id = useId();
  const [tab, setTab] = useState<"models" | "settings">("models");
  const catalog = connection.source?.observedCatalog;
  const models = sourceModelIds(connection.source, connection.models);
  const excluded = new Set(connection.modelPolicy?.excludedModels);
  const draft = useMemberModelDraft(models.map(model => ({ model, allowed: !excluded.has(model) })));
  const publishers = new Map(catalogModels.map(model => [
    model.id, model.catalogProvider === undefined ? model.publisher ?? null : model.catalogProvider,
  ]));
  const title = t("source.editTitle");
  const tabs = [{ id: "models", label: t("pool.memberModels") }, { id: "settings", label: t("pool.memberSettings") }] as const;
  return <Dialog className="owner-member-dialog" title={title} onClose={onClose}>
    <div className="owner-member-identity"><span data-relay-tooltip={connection.name}>{connection.name}</span></div>
    <MemberEditorTabs id={id} label={title} tabs={tabs} active={tab} select={setTab} />
    <div key={tab} className={`owner-member-panel${tab === "settings" ? " owner-source-editor-panel" : ""}`}
      role="tabpanel" id={`${id}-panel`} aria-labelledby={`${id}-${tab}`}>
      {tab === "models" ? <MemberModelList models={models} publishers={publishers}
        controls={{ flags: draft.flags, change: draft.change, disabled: false }}
        empty={catalog ? "sourceCatalog.empty" : "sourceCatalog.notRead"} />
        : <SourceForm connection={connection} onClose={onClose} onSave={onSave} />}
    </div>
    {tab === "models" && <MemberModelActions close={onClose} canSave={draft.changes.size > 0} save={() => {
      change({ type: "saveSourceModels", id: connection.id, changes: Array.from(draft.changes, ([model, allowed]) => ({ model, allowed })) });
      onClose();
    }} />}
  </Dialog>;
}

type Intake = { fields: ReactNode; ready: boolean; busy: boolean; feedback: ReactNode };
type SourceFormProps = {
  connection?: OwnerConnection | undefined;
  intake?: Intake; onSave: (configuration: OwnerSourceConfiguration) => void; onClose: () => void;
};

export function SourceEditor({ title, ...props }: SourceFormProps & { title?: MessageKey }) {
  const { t } = useLocale();
  return <Dialog className="owner-source-dialog" title={t(title ?? (props.connection ? "source.editTitle" : "source.addTitle"))}
    onClose={props.onClose} dismissible={!props.intake?.busy}><SourceForm {...props} /></Dialog>;
}

function SourceForm({ connection, intake, onSave, onClose }: SourceFormProps) {
  const { t } = useLocale();
  const [draft, setDraft] = useState<OwnerSourceConfiguration>(() => ({ name: connection?.name ?? "", baseUrl: sourceEndpoint(connection?.source?.baseUrl) ?? "", wireApi: connection?.source?.wireApi ?? "responses" }));
  const [touched, setTouched] = useState(false);
  const hintId = useId();
  const busy = intake?.busy ?? false;
  const endpoint = intake ? qualifiedSourceEndpoint(draft.baseUrl) : draft.baseUrl.trim();
  const intakeWire = qualifiedSourceWire(endpoint ?? "");
  const invalidEndpoint = touched && !(intake ? endpoint : validSourceEndpoint(draft.baseUrl));
  const valid = validSourceConfiguration(draft) && !!endpoint && (!intake
    || (intake.ready && !/\p{Cc}/u.test(draft.name)));
  return <form className="owner-source-form" aria-busy={busy || undefined} onSubmit={event => {
      event.preventDefault();
      if (busy || !valid || !endpoint) return;
      onSave({ ...draft, baseUrl: endpoint, wireApi: intake ? intakeWire : draft.wireApi });
    }}>
      <div className="owner-source-fields">
        <label>{t("common.name")}<input data-initial-focus="true" disabled={busy} maxLength={80} value={draft.name} onChange={event => setDraft(value => ({ ...value, name: event.target.value }))} autoComplete="off" /></label>
        <label>{t("source.endpoint")}<input type="url" disabled={busy} value={draft.baseUrl} placeholder="https://api.example.com/v1" maxLength={2048} autoComplete="off" spellCheck={false} aria-invalid={invalidEndpoint || undefined} aria-describedby={invalidEndpoint ? hintId : undefined} onBlur={() => setTouched(true)} onChange={event => setDraft(value => ({ ...value, baseUrl: event.target.value }))} /></label>
        {invalidEndpoint && <p className="form-note source-form-error" id={hintId} role="alert">{t(intake ? "sourceIntake.endpoint" : "source.endpointInvalid")}</p>}
        <div className="owner-source-protocol-field"><span>{t("source.protocol")}</span>{intake
          ? <span className="owner-source-protocol-value">{endpoint ? sourceProtocolLabels[intakeWire] : "—"}</span>
          : <OptionMenu label={t("source.protocol")} value={draft.wireApi} options={Object.entries(sourceProtocolLabels).map(([value, label]) => ({ value, label }))} onChange={wireApi => setDraft(value => ({ ...value, wireApi: wireApi as OwnerSourceConfiguration["wireApi"] }))} />}</div>
        {intake?.fields}
      </div>
      {intake ? intake.feedback : !connection && <p className="form-note owner-source-preview-note">{t("source.previewOnly")}</p>}
      <div className="button-row owner-source-form-actions">
        <button type="button" className="button" disabled={busy} onClick={onClose}>{t("common.cancel")}</button>
        <button type="submit" className="button primary-button" disabled={!valid || busy}>{t(busy ? "sourceIntake.saving" : connection || intake ? "common.save" : "common.add")}</button>
      </div>
    </form>;
}
