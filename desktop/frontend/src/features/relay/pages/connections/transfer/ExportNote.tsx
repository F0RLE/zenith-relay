import { useRef, useState, type ChangeEvent } from "react";
import { Eye, FileText, Pencil, Upload } from "lucide-react";
import { useTranslation } from "react-i18next";
import { MarkdownPreview } from "../../../components/MarkdownPreview";
import { IconButton } from "../../../components/Ui";
import { TransferDisclosure } from "./TransferControls";

const maxLength = 2_000;

export function ExportNote({ value, onChange }: { value: string; onChange: (value: string) => void }) {
  const { t } = useTranslation();
  const input = useRef<HTMLInputElement>(null);
  const [preview, setPreview] = useState(false);
  const [error, setError] = useState("");
  const load = async (event: ChangeEvent<HTMLInputElement>) => {
    const file = event.currentTarget.files?.[0];
    event.currentTarget.value = "";
    if (!file) return;
    try {
      // A UTF-8 document within the character limit cannot exceed this bound.
      const content = file.size <= 4 * maxLength ? (await file.text()).replace(/\r\n?/g, "\n") : null;
      if (content === null || content.length > maxLength) {
        setError(t("accounts.exportDescriptionTooLong", { max: maxLength }));
        return;
      }
      onChange(content);
      setPreview(true);
      setError("");
    } catch {
      setError(t("accounts.exportDescriptionReadFailed"));
    }
  };
  return <TransferDisclosure label={t("accounts.importPackageDescription")} icon={<FileText aria-hidden />}>
    <div className="relay-field account-export-description-field">
      <div className="account-export-description-toolbar">
        <label htmlFor="zenith-export-description">{t("accounts.exportDescription")}</label>
        <div className="account-export-description-controls">
          <input ref={input} type="file" accept=".md,text/markdown" onChange={(event) => void load(event)} />
          <IconButton label={t("accounts.loadMarkdown")} icon={<Upload aria-hidden />} onClick={() => input.current?.click()} />
          <div className="markdown-mode-switch" role="group" aria-label={t("accounts.descriptionMode")}>
            <button type="button" aria-pressed={!preview} onClick={() => setPreview(false)}><Pencil aria-hidden />{t("accounts.descriptionEdit")}</button>
            <button type="button" aria-pressed={preview} onClick={() => setPreview(true)}><Eye aria-hidden />{t("accounts.descriptionPreview")}</button>
          </div>
        </div>
      </div>
      {preview ? <div className="account-export-markdown-preview" role="region" aria-label={t("accounts.descriptionPreview")}>
        {value.trim() ? <MarkdownPreview content={value} /> : <p>{t("accounts.descriptionPreviewEmpty")}</p>}
      </div> : <textarea id="zenith-export-description" value={value} maxLength={maxLength}
        placeholder={t("accounts.exportDescriptionPlaceholder")} onChange={(event) => { onChange(event.target.value); setError(""); }} />}
      {error ? <p className="form-note error-text" role="alert">{error}</p> : null}
      <small>{t("accounts.exportDescriptionHint", { count: value.length, max: maxLength })}</small>
    </div>
  </TransferDisclosure>;
}
