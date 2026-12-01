import { useId, useRef, useState } from "react";
import type { KeyboardEvent, PointerEvent } from "react";
import { isPoolMode } from "../../api/poolRotation";
import { ArrowDown, ArrowUp, CalendarClock, Cloud, GripVertical, Layers2, ListOrdered, ShieldCheck, Sparkles, UserRound } from "../../components/Icons";
import type { IconComponent } from "../../components/Icons";
import { WorkspaceEmpty } from "../../components/WorkspaceEmpty";
import { useLocale } from "../../i18n/LocaleProvider";
import type { OwnerConnection } from "./model";
import { movePoolRotationMember, poolRotationKey, rotationModeName, rotationStrategies, updatePoolRotationMember, usesManualOrder, usesRequestShares } from "./poolRotation";
import type { PoolRotationStrategy, PoolRoutingPolicy } from "./poolRotation";
import "./owner-pool-rotation.css";

const STRATEGY_ICONS = {
  automatic: Sparkles,
  subscription_expiry: CalendarClock,
  round_robin: ListOrdered,
  failover: ShieldCheck,
} satisfies Record<PoolRotationStrategy, IconComponent>;

function RotationNumber({ label, name, value, max, unlimited, onChange }: {
  label: string; name: string; value: number; max: number; unlimited?: string; onChange: (value: number) => void;
}) {
  const [draft, setDraft] = useState<string>();
  const text = value === 0 && unlimited ? "" : String(value);
  return <label className="owner-rotation-number">
    <span>{label}</span>
    <input type="number" min={1} max={max} aria-label={name} placeholder={unlimited}
      aria-valuetext={value === 0 ? unlimited : undefined} value={draft ?? text}
      onBlur={() => setDraft(undefined)} onChange={event => {
        const { value: input, valueAsNumber, validity } = event.currentTarget;
        setDraft(input);
        if (validity.badInput) return;
        if (input === "" && unlimited) onChange(0);
        else if (Number.isSafeInteger(valueAsNumber)) {
          const bounded = Math.min(max, Math.max(1, valueAsNumber));
          onChange(bounded);
          if (bounded !== valueAsNumber) setDraft(String(bounded));
        }
      }} />
  </label>;
}

export function OwnerPoolRotation({ policy, connections, onChange, restricted = false }: {
  policy: PoolRoutingPolicy;
  connections: readonly Pick<OwnerConnection, "id" | "kind" | "name" | "paused">[];
  onChange: (policy: PoolRoutingPolicy) => void;
  restricted?: boolean;
}) {
  const { t } = useLocale();
  const [dragged, setDragged] = useState<string | null>(null);
  const [dropTarget, setDropTarget] = useState<string | null>(null);
  const dragPointer = useRef<number | null>(null);
  const listRef = useRef<HTMLDivElement>(null);
  const expiryNote = useId();
  const manualOrder = usesManualOrder(policy.mode);
  const shares = !restricted && usesRequestShares(policy.mode);
  const mode = rotationModeName(policy.mode);
  const hint = mode === "roundRobin" ? "roundRobinHelp" : mode === "failover" ? "failoverHelp" : "automaticHelp";
  const inventory = new Map(connections.map(connection => [poolRotationKey({ id: connection.id, kind: connection.kind === "api" ? "source" : "account" }), connection]));
  const rows = policy.members.map((rule, index) => ({ rule, index, member: inventory.get(poolRotationKey(rule)) }));
  if (!manualOrder) rows.sort((a, b) => Number(a.member?.paused ?? true) - Number(b.member?.paused ?? true));
  const listLabel = t(manualOrder ? "pool.rotation.order" : "pool.members");
  const modeEnabled = (choice: PoolRotationStrategy) => !restricted
    || (isPoolMode(choice) && (!usesManualOrder(choice) || rotationModeName(choice) === mode || rows.length > 0));
  const clearDrag = () => { dragPointer.current = null; setDragged(null); setDropTarget(null); };
  const move = (from: number, to: number) => {
    const next = movePoolRotationMember(policy, from, to);
    if (next !== policy) onChange(next);
  };
  const selectMode = (choice: PoolRotationStrategy) => {
    if (!modeEnabled(choice) || rotationModeName(choice) === mode) return;
    clearDrag();
    onChange({ ...policy, mode: choice });
  };
  const targetAt = (event: PointerEvent<HTMLButtonElement>) => {
    const row = document.elementFromPoint(event.clientX, event.clientY)?.closest<HTMLElement>(".owner-rotation-member");
    return row && listRef.current?.contains(row) ? row.dataset["memberId"] : undefined;
  };
  const startDrag = (event: PointerEvent<HTMLButtonElement>, key: string) => {
    if (!event.isPrimary || event.button !== 0 || dragPointer.current !== null) return;
    event.preventDefault();
    event.currentTarget.focus();
    event.currentTarget.setPointerCapture(event.pointerId);
    dragPointer.current = event.pointerId;
    setDragged(key);
  };
  const trackDrag = (event: PointerEvent<HTMLButtonElement>, key: string) => {
    if (dragPointer.current !== event.pointerId) return;
    const target = targetAt(event);
    setDropTarget(target && target !== key ? target : null);
  };
  const finishDrag = (event: PointerEvent<HTMLButtonElement>, index: number) => {
    if (dragPointer.current !== event.pointerId) return;
    const target = targetAt(event);
    clearDrag();
    if (target) move(index, policy.members.findIndex(item => poolRotationKey(item) === target));
  };
  const cancelDrag = (event: PointerEvent<HTMLButtonElement>) => {
    if (dragPointer.current === event.pointerId) clearDrag();
  };
  const chooseMode = (event: KeyboardEvent<HTMLButtonElement>, index: number) => {
    const offset = { ArrowLeft: -1, ArrowUp: -1, ArrowRight: 1, ArrowDown: 1 }[event.key];
    if (offset === undefined && event.key !== "Home" && event.key !== "End") return;
    event.preventDefault();
    const enabled = rotationStrategies.flatMap((choice, i) => modeEnabled(choice) ? [i] : []);
    const position = enabled.indexOf(index);
    const next = enabled[event.key === "Home" ? 0 : event.key === "End" ? enabled.length - 1
      : (position + (offset ?? 0) + enabled.length) % enabled.length]!;
    selectMode(rotationStrategies[next]!);
    event.currentTarget.parentElement?.querySelectorAll<HTMLButtonElement>('[role="radio"]')[next]?.focus();
  };

  return <section className="owner-pool-rotation" aria-label={t("pool.rotation.title")} onKeyDown={event => {
    if (event.key === "Escape" && dragPointer.current !== null) { event.preventDefault(); clearDrag(); }
  }}>
    <div className="owner-rotation-editor" data-manual-order={manualOrder || undefined} data-request-shares={shares || undefined}
      data-member-limits={!restricted || undefined}>
      <aside className="owner-rotation-strategy" aria-label={t("pool.rotation.strategy")}>
        <h3>{t("pool.rotation.strategy")}</h3>
        <div className="owner-rotation-modes" role="radiogroup" aria-label={t("pool.rotation.strategy")}>
          {rotationStrategies.map((choice, index) => {
            const id = rotationModeName(choice);
            const Icon = STRATEGY_ICONS[choice];
            const label = t(`pool.rotation.modes.${id}`);
            const disabled = !modeEnabled(choice);
            const expiryUnavailable = id === "subscriptionExpiry" && disabled;
            return <button key={id} type="button" role="radio" aria-checked={mode === id} tabIndex={mode === id ? 0 : -1}
              aria-label={label} aria-describedby={expiryUnavailable ? expiryNote : undefined}
              disabled={disabled} onKeyDown={event => chooseMode(event, index)} onClick={() => selectMode(choice)}>
              <Icon /><span>{label}{expiryUnavailable && <small id={expiryNote}>{t("pool.rotation.subscriptionExpiryUnavailable")}</small>}</span>
            </button>;
          })}
        </div>
        {!restricted && mode === "roundRobin" && <label className="owner-rotation-shares"><span>{t("pool.rotation.weighted")}</span><input type="checkbox" role="switch" aria-label={t("pool.rotation.weighted")} checked={policy.mode === "weighted_round_robin"} onChange={event => onChange({ ...policy, mode: event.currentTarget.checked ? "weighted_round_robin" : "round_robin" })} /></label>}
        {restricted && <p className="owner-rotation-hint">{t(`pool.rotation.${hint}`)}</p>}
      </aside>
      <div className="owner-rotation-content">
        <section className="owner-rotation-members">
          <div className="owner-rotation-columns">
            <div className="owner-rotation-members-heading"><h3>{listLabel}</h3><span>{rows.length}</span></div>
            {shares && <span aria-hidden="true">{t("pool.rotation.weight")}</span>}{!restricted && <span aria-hidden="true">{t("pool.rotation.concurrency")}</span>}
          </div>
          <div className="owner-rotation-order" ref={listRef} role="list" aria-label={listLabel}>
            {rows.map(({ rule, index, member }) => {
              const key = poolRotationKey(rule);
              const name = member?.name ?? rule.id;
              const Icon = rule.kind === "account" ? UserRound : Cloud;
              const kind = t(rule.kind === "account" ? "pool.rotation.account" : "pool.rotation.api");
              const status = member && t(member.paused ? "connections.paused" : "pool.enabled");
              return <div key={key} role="listitem" className="owner-rotation-member" data-member-id={key} data-dragging={dragged === key || undefined} data-drop-target={dropTarget === key || undefined}>
                <span className="owner-rotation-avatar" data-enabled={member && !member.paused || undefined}
                  role="img" tabIndex={0} aria-label={status ?? kind} aria-description={status ? kind : undefined}
                  data-relay-tooltip={status ? `${kind} · ${status}` : kind} data-relay-tooltip-press><Icon /></span>
                <div className="owner-rotation-identity">
                  {manualOrder && <>
                    <button type="button" className="owner-rotation-handle" aria-label={t("pool.rotation.reorder", { name })}
                      data-relay-tooltip={t("pool.rotation.reorder", { name })} onPointerDown={event => startDrag(event, key)}
                      onPointerMove={event => trackDrag(event, key)} onPointerUp={event => finishDrag(event, index)}
                      onPointerCancel={cancelDrag} onLostPointerCapture={cancelDrag}><GripVertical /></button>
                    <span className="owner-rotation-rank">{index + 1}</span>
                  </>}
                  <span className="owner-rotation-name"><strong data-relay-tooltip={name} data-relay-tooltip-press>{name}</strong></span>
                </div>
                {shares && <RotationNumber label={t("pool.rotation.weight")} name={t("pool.rotation.memberWeight", { name })}
                  value={rule.weight} max={100} onChange={value => onChange(updatePoolRotationMember(policy, key, "weight", value))} />}
                {!restricted && <RotationNumber label={t("pool.rotation.concurrency")} name={t("pool.rotation.memberConcurrency", { name })}
                  value={rule.maxConcurrency} max={1024} unlimited={t("pool.rotation.unlimited")}
                  onChange={value => onChange(updatePoolRotationMember(policy, key, "maxConcurrency", value))} />}
                {manualOrder && <div className="owner-rotation-order-actions">
                  <button type="button" aria-label={t("pool.rotation.moveUp", { name })} data-relay-tooltip={t("pool.rotation.moveUp", { name })}
                    disabled={index === 0} onClick={() => move(index, index - 1)}><ArrowUp /></button>
                  <button type="button" aria-label={t("pool.rotation.moveDown", { name })} data-relay-tooltip={t("pool.rotation.moveDown", { name })}
                    disabled={index === policy.members.length - 1} onClick={() => move(index, index + 1)}><ArrowDown /></button>
                </div>}
              </div>;
            })}
          </div>
          {!rows.length && <WorkspaceEmpty compact icon={Layers2} title={t("pool.empty")} />}
        </section>
      </div>
    </div>
  </section>;
}
