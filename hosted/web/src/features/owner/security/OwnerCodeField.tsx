import type { Ref } from "react";
import "./owner-code.css";

export function OwnerCodeField({ label, code, setCode, field, busy, invalid, complete, initialFocus }: {
  label: string; code: string; setCode: (code: string) => void; field?: Ref<HTMLInputElement> | undefined;
  busy: boolean; invalid: boolean; complete?: boolean; initialFocus?: boolean;
}) {
  return <label className="owner-code-field">{label}
    <input ref={field} type="text" inputMode="numeric" autoComplete={complete ? "one-time-code" : "off"}
      spellCheck={false} pattern="[0-9]{6}" maxLength={6} required readOnly={busy} value={code}
      aria-invalid={invalid || undefined} data-initial-focus={initialFocus || undefined}
      onChange={event => setCode(event.target.value)} />
  </label>;
}

export const completeOwnerCode = (code: string) => /^[0-9]{6}$/.test(code);
