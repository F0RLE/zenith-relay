import type { ComponentType } from "react";
import { CircleAlert, Cpu } from "../ui/Icons";
import { displayCatalogValue, groupModels } from "../models/modelCatalog";
import { sourceProtocolLabels, sourceWireApis, type GroupProtocols, type SourceWireApi } from "./sourceProtocolBindings";

type ProtocolPickerProps = {
  label: string;
  value: string;
  options: { value: string; label: string; detail?: string; disabled?: boolean }[];
  hint: string;
  disabled: boolean;
  onChange: (value: string) => void;
};

type Props = {
  models: readonly string[];
  groupOf: (model: string) => string | null | undefined;
  saved: GroupProtocols | undefined;
  choices: GroupProtocols;
  supported: (wire: SourceWireApi, model?: string) => boolean;
  verified?: ((wire: SourceWireApi, model: string) => boolean) | undefined;
  optionDetail?: ((wire: SourceWireApi, models: readonly string[], selectable: boolean) => string | undefined) | undefined;
  automaticRoute?: (model: string) => boolean;
  disabled?: boolean;
  labels: {
    group: string; protocol: string; other: string; auto: string; hint: string; empty: string;
    emptyHint?: string;
    forGroup: (name: string) => string;
    count: (n: number) => string;
    excluded: (n: number) => string;
    noRoute?: string;
  };
  Picker: ComponentType<ProtocolPickerProps>;
  onChange: (group: string, protocol?: SourceWireApi) => void;
};

export function SourceGenerationFields({
  models, groupOf, saved, choices, supported, verified, optionDetail, automaticRoute, disabled = false, labels, Picker,
  onChange,
}: Props) {
  const groups = groupModels(models, { metadata: model => ({ catalogProvider: groupOf(model) ?? null }) });
  // Keep saved choices removable when no models in that group are listed.
  for (const provider of Object.keys(saved ?? {})) {
    if (!groups.some(group => group.provider === provider)) {
      groups.push({ id: provider, provider, label: displayCatalogValue(provider), models: [] });
    }
  }
  if (!groups.length) return <div className="source-sheet-empty" role="note"
    tabIndex={labels.emptyHint ? 0 : undefined} data-relay-tooltip={labels.emptyHint}>
    <Cpu />{labels.empty}
  </div>;
  return <div className="source-generation">
    <div className="source-generation-head" aria-hidden="true"><span>{labels.group}</span><span>{labels.protocol}</span></div>
    <ul className="source-generation-list">
      {groups.map(({ provider, label, models: groupModels }) => {
        const name = provider === "other" ? labels.other : label;
        const choice = Object.hasOwn(choices, provider) ? choices[provider] : undefined;
        const hasEvidence = verified ?? supported;
        const blocked = choice ? groupModels.filter(model => !hasEvidence(choice, model)).length : 0;
        const unbound = !choice && !Object.hasOwn(saved ?? {}, provider) && automaticRoute
          && groupModels.length > 0 && !groupModels.some(automaticRoute);
        const warning = blocked ? labels.excluded(blocked) : unbound ? labels.noRoute
          : choice && !groupModels.length && !supported(choice) ? labels.hint : undefined;
        const options = sourceWireApis.flatMap(value => {
          const selectable = groupModels.length ? groupModels.some(model => supported(value, model)) : supported(value);
          const detail = optionDetail?.(value, groupModels, selectable);
          return value === choice || selectable || detail
            ? [{ value, label: sourceProtocolLabels[value], ...(detail && { detail }), disabled: value !== choice && !selectable }]
            : [];
        });
        const count = labels.count(groupModels.length);
        return <li key={provider} data-manual={choice != null}>
          <div className="source-generation-group">
            <strong>{name}</strong>
            <span className="source-generation-count" tabIndex={0} role="note" aria-label={count}
              data-relay-tooltip={[count, ...groupModels.slice(0, 3), ...(groupModels.length > 3 ? ["…"] : [])].join("\n")}>
              {groupModels.length}
            </span>
            {warning && <span className="source-generation-warning" tabIndex={0} role="img" aria-label={warning}
              data-relay-tooltip={warning}><CircleAlert /></span>}
          </div>
          <Picker label={labels.forGroup(name)} value={choice ?? "auto"} disabled={disabled || (!choice && !options.length)}
            hint={warning && warning !== labels.hint ? `${warning}\n${labels.hint}` : labels.hint}
            options={[{ value: "auto", label: labels.auto }, ...options]}
            onChange={value => onChange(provider, sourceWireApis.find(wire => wire === value))} />
        </li>;
      })}
    </ul>
  </div>;
}
