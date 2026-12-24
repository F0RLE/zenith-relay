import { useEffect, useId, useRef, useState } from "react";
import { ChevronDown, FolderOpen } from "@shared/ui/Icons";
import { useTranslation } from "react-i18next";
import { FailureNotice } from "@shared/ui/FailureNotice";
import { relayCommands } from "@/features/relay/api/commands";
import type { LaunchApplication, LaunchPathSetting } from "@/features/relay/api/types";
import { Button, IconButton } from "@/features/relay/components/Ui";

export function ApplicationLaunchSettings({ application, label }: { application: LaunchApplication; label: string }) {
  const { t } = useTranslation();
  const formId = useId();
  const trigger = useRef<HTMLButtonElement>(null);
  const [open, setOpen] = useState(false);
  const [setting, setSetting] = useState<LaunchPathSetting | null>(null);
  const [draft, setDraft] = useState("");
  const [pending, setPending] = useState<"save" | "pick" | null>(null);
  const [failure, setFailure] = useState<"load" | "save" | "pick" | null>(null);
  const [saved, setSaved] = useState(false);
  const [reload, setReload] = useState(0);
  useEffect(() => {
    let active = true;
    void relayCommands.getApplicationLaunchPath(application).then((value) => {
      if (active) { setSetting(value); setDraft(value.path ?? ""); setFailure(null); }
    }).catch(() => { if (active) { setFailure("load"); setOpen(true); } });
    return () => { active = false; };
  }, [application, reload]);

  const save = async (path: string | null) => {
    setPending("save");
    setFailure(null);
    setSaved(false);
    try {
      const value = await relayCommands.setApplicationLaunchPath(application, path);
      setSetting(value);
      setDraft(value.path ?? "");
      setSaved(true);
    } catch { setFailure("save"); }
    finally { setPending(null); }
  };
  const pick = async () => {
    setPending("pick");
    setFailure(null);
    setSaved(false);
    try {
      const path = await relayCommands.pickApplicationLaunchPath(application, draft.trim() || setting?.detectedPath || null);
      if (path !== null) setDraft(path);
    } catch { setFailure("pick"); }
    finally { setPending(null); }
  };
  const disabled = !setting || Boolean(pending);
  const changed = draft.trim() !== (setting?.path ?? "");
  const path = setting?.path || setting?.detectedPath;
  const windowsApp = path?.startsWith("shell:AppsFolder\\");
  const file = windowsApp ? t("integrations.launchPathWindowsApp") : path?.split(/[\\/]/).pop();
  const cancel = () => {
    setDraft(setting?.path ?? "");
    if (setting) setFailure(null);
    setSaved(false);
    setOpen(false);
    trigger.current?.focus();
  };
  return <div className="application-launch-settings" onKeyDown={event => {
    if (event.key === "Escape" && open && !pending) cancel();
  }}>
    <header>
      <h2>{label}</h2>
      <button ref={trigger} className="relay-button ghost application-path-trigger" type="button" aria-expanded={open} aria-controls={formId}
        aria-label={`${t("integrations.launchPath")}: ${label}`} data-relay-tooltip={windowsApp ? file : path ?? t("integrations.launchPath")}
        onClick={() => setOpen(!open)}>
        <FolderOpen aria-hidden /><span>{file || t("integrations.launchPath")}</span><ChevronDown aria-hidden />
      </button>
    </header>
    <form id={formId} hidden={!open} className="application-launch-path" data-application={application} onSubmit={event => {
      event.preventDefault();
      if (!disabled && changed) void save(draft.trim() || null);
    }}>
      <label className="relay-field">
        <span>{t("integrations.launchPath")}</span>
        <input
          value={draft}
          onChange={(event) => { setDraft(event.target.value); setSaved(false); setFailure(null); }}
          placeholder={setting?.detectedPath?.startsWith("shell:AppsFolder\\")
            ? t("integrations.launchPathWindowsApp")
            : setting?.detectedPath ?? (setting ? t("integrations.launchPathNotDetected") : "")}
          disabled={disabled}
          aria-describedby={failure && failure !== "load" ? `${formId}-error` : undefined}
          autoComplete="off"
          spellCheck={false}
        />
      </label>
      <div className="inline-actions">
        <IconButton label={t("integrations.chooseApplication")} disabled={disabled} busy={pending === "pick"} icon={<FolderOpen aria-hidden />} onClick={() => void pick()} />
        <Button variant="ghost" disabled={Boolean(pending)} onClick={cancel}>{t("common.cancel")}</Button>
        <Button type="submit" variant="primary" disabled={disabled || !changed} busy={pending === "save"}>{t("common.save")}</Button>
      </div>
      <small>{t("integrations.launchPathHint")}</small>
      {failure === "load" ? <FailureNotice message={t("integrations.launchPathLoadFailed")}>
        <Button onClick={() => setReload((value) => value + 1)}>{t("common.retry")}</Button>
      </FailureNotice> : failure ? <small id={`${formId}-error`} role="alert">
        {t(failure === "pick" ? "integrations.launchPathInvalid" : "integrations.launchPathSaveFailed")}
      </small> : null}
      {saved ? <small role="status">{t("feedback.saved")}</small> : null}
    </form>
  </div>;
}
