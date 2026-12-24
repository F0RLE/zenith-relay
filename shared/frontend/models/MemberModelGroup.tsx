import { useId, useState, type ReactNode } from "react";
import { ChevronDown } from "../ui/Icons";
import "./member-model-group.css";

type Selection = {
  label: string;
  switchClassName: string;
  enabled: number;
  total: number;
  disabled: boolean;
  change: (allowed: boolean) => void;
};

export function MemberModelGroup({ className, provider, name, count, selection, children }: {
  className: string;
  provider: string;
  name: string;
  count: string;
  selection?: Selection | undefined;
  children: ReactNode;
}) {
  const id = useId();
  const [expanded, setExpanded] = useState(true);
  return <div className={className} data-model-provider={provider}>
    <div className="relay-model-group-head">
      <button type="button" className="relay-model-group-disclosure" aria-expanded={expanded} aria-controls={id}
        onClick={() => setExpanded(value => !value)}>
        <strong>{name}</strong><span>{count}</span><ChevronDown />
      </button>
      {selection && <label className="relay-model-group-selection">
        <input type="checkbox" className={selection.switchClassName} aria-label={selection.label} data-relay-tooltip={selection.label}
          checked={selection.enabled === selection.total} disabled={selection.disabled}
          ref={input => { if (input) input.indeterminate = selection.enabled > 0 && selection.enabled < selection.total; }}
          onChange={event => selection.change(event.currentTarget.checked)} />
      </label>}
    </div>
    <div id={id} hidden={!expanded}>{children}</div>
  </div>;
}
