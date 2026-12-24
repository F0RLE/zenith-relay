import { useId, useMemo, useRef, useState, type ComponentType, type ReactNode } from "react";
import { proxyImportLines, type ProxyImportLine } from "./proxy";
import { CircleCheck, Eye, EyeOff, Loader, Upload } from "../ui/Icons";
import "./proxy-import-dialog.css";

type DialogProps = {
  title: string; className: string; dismissible: boolean; onClose: () => void;
  footer: ReactNode; children: ReactNode;
};
type Draft = { text: string; readonly lines: readonly ProxyImportLine[] };
type ImportError = { error: string; invalid?: true };

export function ProxyImportDialog<Result>({ Dialog, labels, validate, onImport, renderDetails, file, onClose }: {
  Dialog: ComponentType<DialogProps>;
  labels: {
    title: string; list: string; placeholder: string; reveal: string; hide: string; cancel: string; addMore: string; done: string;
    submit: (count: number) => string; summary: (result: Result) => string;
  };
  validate?: (draft: Draft) => string | undefined;
  onImport: (draft: Draft) => Promise<{ result: Result } | ImportError | null>;
  renderDetails?: (result: Result) => ReactNode;
  file?: {
    label: string; password: string; choose: string; ready: (password: string) => boolean;
    import: (password: string) => Promise<{ result: Result } | ImportError | null>;
  };
  onClose: () => void;
}) {
  const id = useId();
  const [text, setText] = useState("");
  const [password, setPassword] = useState<string | null>(null);
  const fromFile = file && password !== null;
  const [revealed, setRevealed] = useState(false);
  const [completed, setCompleted] = useState<{ result: Result } | null>(null);
  const [error, setError] = useState<ImportError>();
  const [busy, setBusy] = useState(false);
  const flight = useRef(false);
  const draft = useMemo<Draft>(() => {
    let lines: ProxyImportLine[] | undefined;
    return { text, get lines() { return lines ??= proxyImportLines(text); } };
  }, [text]);
  const problem = (completed ? undefined : validate?.(draft)) ?? (error?.invalid ? error.error : undefined);
  const count = problem ? 0 : draft.lines.length;
  const ready = fromFile ? file.ready(password) : count > 0 && !problem;
  const close = () => { if (!flight.current) onClose(); };

  async function submit() {
    if (!ready || flight.current) return;
    flight.current = true;
    setError(undefined);
    setBusy(true);
    try {
      const outcome = fromFile ? await file.import(password) : await onImport(draft);
      if (!outcome) return;
      if ("error" in outcome) { setError(outcome); return; }
      setCompleted(outcome);
      setPassword(null);
      setText("");
      setRevealed(false);
    } finally {
      flight.current = false;
      setBusy(false);
    }
  }

  const toggleLabel = revealed ? labels.hide : labels.reveal;
  return <Dialog title={labels.title} className="relay-editor-dialog proxy-import-dialog" dismissible={!busy} onClose={close}
    footer={completed ? <>
      <button className="relay-button secondary" type="button" onClick={() => setCompleted(null)}>{labels.addMore}</button>
      <button className="relay-button primary" type="button" autoFocus onClick={close}>{labels.done}</button>
    </> : <>
      <button className="relay-button secondary" type="button" disabled={busy} onClick={close}>{labels.cancel}</button>
      <button className="relay-button primary proxy-import-submit" type="submit" form={id}
        disabled={busy || !ready} aria-busy={busy || undefined}>
        {busy ? <Loader /> : <Upload />}<span>{fromFile ? file.choose : labels.submit(count)}</span>
      </button>
    </>}>
    {completed ? <div className="proxy-import-content">
      <p className="proxy-import-summary" role="status"><CircleCheck />{labels.summary(completed.result)}</p>
      {renderDetails?.(completed.result)}
    </div> : <form id={id} className="proxy-import-content" onSubmit={event => { event.preventDefault(); void submit(); }}>
      {fromFile ? <label className="relay-field"><span>{file.password}</span>
        <input type="password" autoFocus autoComplete="off" maxLength={1024} value={password} readOnly={busy}
          onChange={event => { setPassword(event.currentTarget.value); setError(undefined); }} /></label> :
      <div className="proxy-import-field">
        <label htmlFor={`${id}-lines`}>{labels.list}</label>
        <div className="proxy-import-input">
          <textarea id={`${id}-lines`} rows={5} autoFocus data-initial-focus
            className={revealed ? undefined : "proxy-import-masked"} readOnly={busy}
            value={text} placeholder={labels.placeholder} autoComplete="off"
            autoCorrect="off" autoCapitalize="none" spellCheck={false}
            aria-invalid={Boolean(problem) || undefined} aria-describedby={problem ? `${id}-error` : undefined}
            onChange={event => { setText(event.target.value); setError(undefined); }} />
          <button className="relay-icon-button proxy-import-reveal" type="button" aria-label={toggleLabel}
            data-relay-tooltip={toggleLabel} aria-controls={`${id}-lines`}
            onClick={() => setRevealed(value => !value)}>{revealed ? <EyeOff /> : <Eye />}</button>
        </div>
      </div>}
      {(problem || error) && <p id={`${id}-error`} className="proxy-import-error" role="alert">{problem ?? error?.error}</p>}
      {file && !text && <button type="button" disabled={busy} className="relay-button ghost"
        onClick={() => { setPassword(fromFile ? null : ""); setError(undefined); }}>{fromFile ? labels.list : file.label}</button>}
    </form>}
  </Dialog>;
}
