import { useId, type ComponentPropsWithoutRef, type ReactNode } from "react";
import { providerDefaults, type ApiProviderKind } from "./apiProviderPresets";

function nextProviderIndex(key: string, index: number, count: number) {
  if (key === "Home") return 0;
  if (key === "End") return count - 1;
  const offset = key === "ArrowRight" || key === "ArrowDown" ? 1 : key === "ArrowLeft" || key === "ArrowUp" ? -1 : 0;
  return offset ? (index + offset + count) % count : null;
}

export function ApiProviderSetup<Provider extends ApiProviderKind>({ provider, providers, pickerLabel, customLabel, disabled, onSelect, children }: {
  provider: Provider | null; providers: readonly Provider[];
  pickerLabel: string; customLabel: string; disabled?: boolean;
  onSelect: (provider: Provider) => void; children: ReactNode;
}) {
  const pickerId = useId();
  const configurationId = useId();
  const label = (kind: ApiProviderKind) => providerDefaults[kind].name || customLabel;
  const select = (kind: Provider) => {
    if (!disabled && kind !== provider) onSelect(kind);
  };

  return <div className="api-provider-setup">
    <div className="api-provider-picker">
      <h3 id={pickerId}>{pickerLabel}</h3>
      <div className="api-provider-options" role="radiogroup" aria-labelledby={pickerId}>
        {providers.map((kind, index) => <button key={kind} type="button" role="radio" aria-checked={provider === kind}
          disabled={disabled} tabIndex={provider === kind || (!provider && index === 0) ? 0 : -1}
          onClick={() => select(kind)}
          onKeyDown={event => {
            const position = nextProviderIndex(event.key, index, providers.length);
            if (position === null) return;
            const next = providers[position];
            if (!next) return;
            event.preventDefault();
            select(next);
            event.currentTarget.parentElement?.querySelectorAll<HTMLButtonElement>("button")[position]?.focus();
          }}>
          <span className="api-provider-title">{label(kind)}</span>
        </button>)}
      </div>
    </div>
    {provider && <section className="api-provider-configuration" aria-labelledby={configurationId}>
      <h3 id={configurationId}>{label(provider)}</h3>
      {children}
    </section>}
  </div>;
}

type LabeledInput = ComponentPropsWithoutRef<"input"> & { label: string };

export function ApiProviderIdentity({ name: { label: nameLabel, ...name }, endpoint: { label: endpointLabel, ...endpoint },
  initialFocus, feedback }: {
  name: LabeledInput; endpoint: LabeledInput; initialFocus?: boolean; feedback?: ReactNode;
}) {
  return <>
    <label className="relay-field"><span>{nameLabel}</span>
      <input data-initial-focus={initialFocus || undefined} autoComplete="off" required {...name} />
    </label>
    <label className="relay-field"><span>{endpointLabel}</span>
      <input type="url" autoComplete="off" autoCapitalize="none"
        spellCheck={false} required {...endpoint} />
    </label>
    {feedback}
  </>;
}
