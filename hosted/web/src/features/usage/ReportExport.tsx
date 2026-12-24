import { useEffect, useRef, useState } from "react";
import { ControlError } from "@/api/control";
import { useWorkspaceFailure } from "@/features/app/WorkspaceFeedback";
import type { UsageExportFormat } from "@/api/usage/usageReport";
import { downloadBlob } from "@/components/downloadBlob";
import { Braces, Download, Table } from "@/components/Icons";
import { ResourceMenu } from "@/components/ResourceMenu";
import { useLocale } from "@/i18n/LocaleProvider";
import { reportErrorLabel, reportReadError } from "./ReportTools";

type DownloadReport = (format: UsageExportFormat, signal: AbortSignal) => Promise<Blob>;

export function useReportExport(download: DownloadReport | undefined, login: string, selection: string) {
  const { t } = useLocale();
  const request = useRef<AbortController>(null);
  const [busy, setBusy] = useState<UsageExportFormat>();
  const [error, setError] = useState<{ cause: unknown; format: UsageExportFormat }>();
  useEffect(() => {
    setError(undefined);
    setBusy(undefined);
    return () => { request.current?.abort(); request.current = null; };
  }, [selection]);

  async function save(format: UsageExportFormat) {
    if (request.current || !download) return;
    const controller = new AbortController();
    request.current = controller;
    setBusy(format);
    setError(undefined);
    try {
      const data = await download(format, AbortSignal.any([controller.signal, AbortSignal.timeout(12000)]));
      controller.signal.throwIfAborted();
      downloadBlob(data, `relay-usage.${format}`);
    } catch (e) {
      if (controller.signal.aborted) return;
      if (e instanceof ControlError && e.status === 401) location.replace(login);
      else setError({ cause: e, format });
    } finally {
      if (request.current === controller) request.current = null;
      if (!controller.signal.aborted) setBusy(undefined);
    }
  }

  const code = error && reportReadError(error.cause);
  useWorkspaceFailure(error && code ? {
    brief: t("feedback.export"), title: t("feedback.exportTitle"),
    message: t(reportErrorLabel(code, error.format)), cause: error.cause,
    action: download && !["report_too_large", "report_forbidden", "invalid_filter", "report_not_found"].includes(code)
      ? { label: t("common.retry"), run: () => void save(error.format) } : undefined,
  } : undefined);
  return { save, busy, disabled: !download || !!busy };
}

type Export = ReturnType<typeof useReportExport>;

export function ReportExportButton({ action, csv = false }: { action: Export; csv?: boolean }) {
  const { t } = useLocale();
  const icon = <Download aria-hidden="true" />;
  const label = t(action.busy ? "report.preparingExport" : csv ? "report.export" : "report.downloadJson");
  if (csv) return <ResourceMenu label={label} tooltip={label} icon={icon} triggerClass="icon-button report-export-button"
    actions={[
      { label: t("report.downloadJson"), icon: <Braces />, disabled: action.disabled, run: () => { void action.save("json"); } },
      { label: t("report.downloadCsv"), icon: <Table />, disabled: action.disabled, run: () => { void action.save("csv"); } },
    ]} />;
  return <button type="button" className="icon-button report-export-button" aria-label={label} data-relay-tooltip={label}
    aria-disabled={action.disabled} onClick={() => { if (!action.disabled) void action.save("json"); }}>{icon}</button>;
}
