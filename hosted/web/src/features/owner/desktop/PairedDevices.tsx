import { useEffect, useRef, useState } from "react";
import {
  changeDevice, desktopReadScopes, readDevices, validDeviceApproval, validDeviceLabel,
  type ChangeDevice, type DesktopReadScope, type DeviceList, type PairedDevice,
} from "@/api/devices";
import { ControlError, observeControl } from "@/api/control";
import { OwnerConfirmationCancelled, ownerConfirmationMessage } from "@/api/owner/ownerSession";
import { WorkspacePending } from "@/components/WorkspacePending";
import { useLocale } from "@/i18n/LocaleProvider";
import { FailureNotice } from "@shared/ui/FailureNotice";
import { useWorkspaceFeedback, WorkspaceFailure } from "@/features/app/WorkspaceFeedback";
import { useFormatters } from "@/i18n/format";
import type { MessageKey } from "@/i18n/types";
import { useControlEdits } from "../models/useControlEdits";

type Props = { csrf: string };
const labels = { pending:"device.pending", active:"status.active", expired:"account.expired", revoked:"status.revoked" } as const;
const scopes = { "overview.read": "device.scopeOverview", "usage.read": "device.scopeUsage" } as const;

function Manager({csrf}:Props) {
  const {t} = useLocale();
  const { success } = useWorkspaceFeedback();
  const { formatUtcMinute } = useFormatters();
  const [list,setList]=useState<DeviceList>();
  const [error,setError]=useState<MessageKey>(),[label,setLabel]=useState("");
  const [grants,setGrants]=useState<DesktopReadScope[]>([]);
  const [pool,setPool]=useState(false);
  const [code,setCode]=useState(""),[selected,setSelected]=useState(""),[confirm,setConfirm]=useState("");
  const last=useRef<{signature:string;op:string}|undefined>(undefined);
  const { gate, reload, busy, refresh, startWrite, finishWrite } = useControlEdits();
  useEffect(() => observeControl(readDevices, list => {
    setList(list); setError(e => e === "unavailable.server" || e === "device.refreshFailed" || e === "device.retry" ? undefined : e);
  }, e => {
    if (e instanceof ControlError && e.status === 401) location.replace("/admin/login");
    else { setList(undefined); setError(e => e === "device.refreshFailed" ? e : "unavailable.server"); }
  }, { gate }), [gate, reload]);
  useEffect(() => {
    // Refresh once at the next visible deadline, not on a keep-alive interval.
    const now = Date.now();
    const deadlines = list?.items.filter(r => r.state === "pending" || r.state === "active")
      .map(r => (r.expires_at_s + 1) * 1000 - now).filter(ms => ms > 0);
    if (!deadlines?.length) return;
    const timer = window.setTimeout(() => { if (!document.hidden) refresh(); }, Math.min(...deadlines, 2_147_483_647));
    return () => window.clearTimeout(timer);
  }, [list, refresh]);

  async function apply(action:ChangeDevice["action"],row?:PairedDevice) {
    if (!startWrite()) return;
    setError(undefined);
    try{
      const scope = action==="invite" ? grants : action==="approve" ? row?.read_scopes : undefined;
      const managePool = action === "invite" ? pool : action === "approve" && row?.manage_pool === true;
      const signature=JSON.stringify([action,row?.id,row?.revision,action==="invite"?label:action==="approve"?code:"",scope,managePool]);
      if(last.current?.signature!==signature)last.current={signature,op:crypto.randomUUID()};
      const op=last.current.op;
      const cmd:ChangeDevice={action,operation_id:op,device_id:row?.id??op,expected_revision:row?.revision??"0",
        ...(action==="invite"?{label:label.trim()}:action==="approve"?{approval_code:code.trim()}:{}),
        ...(scope?.length ? {read_scopes: scope} : {}), ...(managePool ? {manage_pool: true} : {})};
      await changeDevice(cmd,csrf);
      setSelected(action==="invite"?op:"");setCode("");setLabel("");setGrants([]);setPool(false);setConfirm("");last.current=undefined;
      try { setList(await readDevices()); success(t("feedback.saved")); }
      catch (error) {
        if (error instanceof ControlError && error.status === 401) throw error;
        setList(undefined);
        setError("device.refreshFailed");
      }
    }catch(e){
      if(e instanceof OwnerConfirmationCancelled)return;
      if(e instanceof ControlError && e.status===401)location.replace("/admin/login");
      else if(e instanceof ControlError && e.code==="device_changed"){setError("device.changed");refresh();}
      else setError(ownerConfirmationMessage(e) ?? (e instanceof ControlError && e.code==="device_limit"?"device.limit":"device.retry"));
    }finally{finishWrite();}
  }
  function retryDevices() { setList(undefined); setError(undefined); refresh(); }
  return <div className="device-manager entry-catalog">
    {error && (list ? <WorkspaceFailure message={t(error)}
      action={error === "device.retry" ? { label: t("device.refresh"), run: retryDevices } : undefined} />
      : <FailureNotice message={t(error)}>
        <button className="key-button key-secondary" onClick={retryDevices}>{t("device.refresh")}</button>
      </FailureNotice>)}
    {!list ? (!error && <WorkspacePending as="p" />) : <>
      <form className="owner-setup-form" onSubmit={e=>{e.preventDefault();if(validDeviceLabel(label.trim()))void apply("invite");}}>
        <label>{t("device.label")}<input autoComplete="off" maxLength={64} value={label} disabled={busy} onChange={e=>setLabel(e.target.value)} /></label>
        <fieldset className="device-read-scopes" disabled={busy}>
          <legend>{t("device.permissions")}</legend>
          <span>{t("device.scopeConnections")}</span>
          {desktopReadScopes.map(scope => <label key={scope}>
            <input type="checkbox" checked={grants.includes(scope)} onChange={e => {
              const checked = e.target.checked;
              setGrants(current => desktopReadScopes.filter(s => s===scope ? checked : current.includes(s)));
            }} />
            {t(scopes[scope])}
          </label>)}
          <label><input type="checkbox" checked={pool} onChange={e => setPool(e.target.checked)} />{t("device.scopePool")}</label>
        </fieldset>
        <button className="key-button key-secondary" disabled={busy||!validDeviceLabel(label.trim())}>{t("device.invite")}</button>
      </form>
      {list.items.length>0 && <ul className="catalog-list">{list.items.map(row=><li key={row.id} className="catalog-editor">
        <div className="catalog-identity"><strong>{row.label}</strong>
          <small>{[t(labels[row.state]), t(row.read_scopes.length || row.manage_pool ? "device.scopeConnections" : "device.scope"),
            ...row.read_scopes.map(s => t(scopes[s])), ...(row.manage_pool ? [t("device.scopePool")] : [])].join(" · ")}</small>
          <small>{t("keys.validUntil")}: {formatUtcMinute(row.expires_at_s)}</small>
          {row.last_used_at_s && <small>{t("device.lastUsed")}: {formatUtcMinute(row.last_used_at_s)}</small>}</div>
        {row.state==="pending" && (selected===row.id ? <form className="owner-setup-form"
          onSubmit={e=>{e.preventDefault();if(validDeviceApproval(row.id, code.trim())) void apply("approve",row);}}>
          <label>{t("device.invitation")}<input readOnly value={`${location.origin}/admin/connections#relay-device=${list.installation_id}.${row.id}`} onFocus={e=>e.target.select()} /></label>
          <label>{t("device.review")}<input autoComplete="off" spellCheck={false} value={code} maxLength={110} onChange={e=>setCode(e.target.value)} /></label>
          <button className="key-button key-primary" disabled={busy||!validDeviceApproval(row.id, code.trim())}>{t("device.approve")}</button>
        </form> : <button className="key-button key-secondary" disabled={busy} onClick={()=>{setSelected(row.id);setCode("");}}>{t("device.reviewInvite")}</button>)}
        {(row.state==="active" || row.state==="pending") && <div className="catalog-actions">
          <button className="key-button key-secondary" disabled={busy} onClick={()=>confirm===row.id?void apply("revoke",row):setConfirm(row.id)}>
            {t(confirm===row.id?"device.confirmRevoke":row.state==="pending"?"common.cancel":"device.revoke")}</button>
          {confirm===row.id && <button className="key-button key-secondary" disabled={busy} onClick={()=>setConfirm("")}>{t("common.cancel")}</button>}
        </div>}
      </li>)}</ul>}
    </>}
  </div>;
}
export function PairedDevices(props:Props) {
  const {t}=useLocale();const [open,setOpen]=useState(false);
  return <details className="device-panel" onToggle={e=>setOpen(e.currentTarget.open)}>
    <summary>{t("device.title")}</summary>{open && <Manager {...props}/>}
  </details>;
}
