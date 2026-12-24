import { useId, type ReactNode } from "react";
import { ChevronDown, Clock3 } from "../../ui/Icons";
import { accountSignInMethodIds, accountSignInMethods, type AccountSignInMethod } from "./accountSignInMethods";

type MethodChoice = {
  value: AccountSignInMethod;
  label: string;
  options?: readonly AccountSignInMethod[];
  onChange?: ((method: AccountSignInMethod) => void) | undefined;
  initialFocus?: boolean;
};

function AccountSignInMethodChoice({ value, label, options = accountSignInMethodIds, onChange, initialFocus }: MethodChoice) {
  const name = useId();
  return <fieldset className="oauth-client-choice" disabled={!onChange}>
    <legend className="sr-only">{label}</legend>
    <div className="oauth-client-options">
      {options.map(method => <label className="oauth-client-option" key={method}>
        <input type="radio" className="sr-only" name={name} checked={value === method} value={method}
          data-initial-focus={Boolean(onChange && initialFocus && value === method) || undefined}
          onChange={() => onChange?.(method)} />
        <span>{accountSignInMethods[method]}</span>
      </label>)}
    </div>
  </fieldset>;
}

export function AccountSignInWorkspace({ method, progress, actions, notes, notice, footer, page, busy }: {
  method?: MethodChoice;
  progress?: ReactNode;
  actions: ReactNode;
  notes: ReactNode;
  notice?: ReactNode;
  footer?: ReactNode;
  page?: ReactNode;
  busy?: boolean;
}) {
  // Keep Notes mounted when the sign-in page opens or closes beside it.
  return <div className={page ? "oauth-workspace" : undefined}>
    <div className="relay-form oauth-waiting" aria-busy={busy}>
      {method && <AccountSignInMethodChoice {...method} />}
      {progress}
      {actions && <div className="oauth-link-actions">{actions}</div>}
      {notice}
      {notes}
      {footer}
    </div>
    {page}
  </div>;
}

export function AccountSignInCountdown({ label, seconds }: {
  label: string;
  seconds?: number | undefined;
}) {
  const hours = Math.floor((seconds ?? 0) / 3600);
  const minutes = Math.floor(((seconds ?? 0) % 3600) / 60);
  const remainder = (seconds ?? 0) % 60;
  return <div className="oauth-expiry" role={seconds === undefined ? "status" : "timer"}>
    <Clock3 />
    <span>{label}</span>
    {seconds !== undefined && <strong>
      {hours > 0 ? `${hours}:${String(minutes).padStart(2, "0")}` : minutes}:{String(remainder).padStart(2, "0")}
    </strong>}
  </div>;
}

export function AccountSignInNotes({ label, expanded, onToggle, children }: {
  label: string;
  expanded: boolean;
  onToggle: () => void;
  children: ReactNode;
}) {
  const id = useId();
  return <section className="oauth-notes">
    <button type="button" className="oauth-notes-toggle" aria-expanded={expanded} aria-controls={id} onClick={onToggle}>
      <span>{label}</span><ChevronDown />
    </button>
    <div id={id} hidden={!expanded}>{expanded && children}</div>
  </section>;
}
