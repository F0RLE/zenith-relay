import { useEffect, useRef, useState, type ComponentType, type KeyboardEvent, type PointerEvent, type ReactNode } from "react";
import {
  boundPoolMemberControl, poolMemberControlBounds, poolMemberKey, rotationChoiceIndex, rotationModeName, rotationMove,
  rotationStrategies, usesManualOrder, usesRequestShares, type PoolMemberControl, type PoolRotationStrategy,
  type PoolRoutingMember, type PoolRoutingMode, type RotationCapabilities, type RotationEdit, type RotationLoad, type RotationPressure,
} from "./poolRotation";
import { usePointerDragListeners, type PointerDragPosition } from "../hooks/usePointerDragListeners";
import { ArrowDown, ArrowUp, CalendarClock, Cloud, GripVertical, ListOrdered, ShieldCheck, Sparkles, UserRound } from "../ui/Icons";
import type { ConnectionStatusTone } from "../connections/connectionStatus";
import "./member-state.css";

const icons = {
  automatic: <Sparkles />, subscription_expiry: <CalendarClock />, round_robin: <ListOrdered />, failover: <ShieldCheck />,
  account: <UserRound />, source: <Cloud />, grip: <GripVertical />, up: <ArrowUp />, down: <ArrowDown />,
};

type Row = PoolRoutingMember & {
  name: string;
  status?: string | undefined;
  statusLabel?: string | undefined;
  tone?: ConnectionStatusTone | undefined;
  enabled?: boolean | undefined;
  load?: RotationLoad | undefined;
  limitCeiling?: number | undefined;
  limitsLocked?: boolean;
};
type Labels = {
  strategy: string;
  mode: (id: ReturnType<typeof rotationModeName>) => string;
  weighted: string;
  order: string;
  members: string;
  weight: string;
  maxConcurrency: string;
  unlimited: string;
  requestsPerMinute: string;
  minuteHeading: string;
  noMinuteLimit: string;
  load: (active: number, slots: number) => string;
  pressure: (id: RotationPressure) => string;
  account: string;
  source: string;
  memberWeight: (name: string) => string;
  memberConcurrency: (name: string) => string;
  memberRpm: (name: string) => string;
  reorder: (name: string) => string;
  moveUp: (name: string) => string;
  moveDown: (name: string) => string;
};
export type OrderButtonProps = { label: string; icon: ReactNode; disabled: boolean; onClick: () => void };
export type ShareSwitchProps = { label: string; checked: boolean; disabled: boolean; onChange: (checked: boolean) => void };
type Props = {
  mode: PoolRoutingMode;
  rows: readonly Row[];
  capabilities: RotationCapabilities;
  onEdit: (edit: RotationEdit) => void;
  saving?: boolean;
  disabled?: boolean;
  labels: Labels;
  orderActionsClass?: string;
  OrderButton: ComponentType<OrderButtonProps>;
  ShareSwitch: ComponentType<ShareSwitchProps>;
  feedback?: ReactNode;
  strategyControls?: ReactNode;
  empty?: ReactNode;
};

function RotationNumber({ field, row, labels, disabled, saving, onEdit }: {
  field: PoolMemberControl; row: Row; labels: Labels; disabled: boolean; saving: boolean;
  onEdit: Props["onEdit"];
}) {
  const optional = field !== "weight";
  const placeholder = field === "requestsPerMinute" ? labels.noMinuteLimit : optional ? labels.unlimited : undefined;
  const label = (field === "requestsPerMinute" ? labels.memberRpm : optional ? labels.memberConcurrency : labels.memberWeight)(row.name);
  const maximum = field === "maxConcurrency" && row.limitCeiling != null ? row.limitCeiling : poolMemberControlBounds[field].max;
  const value = row[field] ?? 0;
  const text = optional && value === 0 ? "" : String(value);
  const [draft, setDraft] = useState<string>();
  // Don't overwrite later keystrokes with the acknowledgment of an older edit.
  useEffect(() => { if (!saving) setDraft(undefined); }, [saving, text]);
  if (optional && row.limitsLocked) return <div className="pool-routing-number pool-routing-locked"><span>{labels[field]}</span>—</div>;
  return <label className="pool-routing-number" data-relay-tooltip={label}>
    <span>{labels[field]}</span>
    <input type="number" min={1} max={maximum} disabled={disabled}
      aria-label={label}
      placeholder={placeholder} aria-valuetext={!value ? placeholder : undefined}
      value={draft ?? text} onBlur={() => { if (!saving) setDraft(undefined); }}
      onChange={event => {
        const { value: input, valueAsNumber, validity } = event.currentTarget;
        setDraft(input);
        // Browsers expose an incomplete number (e.g. "-") as an empty value too.
        if (validity.badInput) return;
        const numeric = optional && !input ? 0 : valueAsNumber;
        if (!Number.isSafeInteger(numeric) || (optional && numeric < 0)) return;
        const bounded = boundPoolMemberControl(field, Math.min(numeric, maximum));
        if (bounded === undefined) return;
        if (bounded !== numeric || !bounded) setDraft(bounded ? String(bounded) : "");
        onEdit({ type: "member", member: poolMemberKey(row), field, value: bounded });
      }} />
  </label>;
}

function useRotationDrag(rows: readonly Row[], movable: boolean, move: (from: number, to: number) => void) {
  const listRef = useRef<HTMLDivElement>(null);
  const dragRef = useRef<(PointerDragPosition & { member: string }) | null>(null);
  const [dragged, setDragged] = useState<string | null>(null);
  const [target, setTarget] = useState<string | null>(null);
  const cancel = () => { dragRef.current = null; setDragged(null); setTarget(null); };
  const targetAt = (x: number, y: number) => {
    const row = document.elementFromPoint(x, y)?.closest<HTMLElement>("[data-member-id]");
    return row && listRef.current?.contains(row) ? row.dataset["memberId"] : undefined;
  };
  useEffect(() => {
    if (dragged && (!movable || !rows.some(row => poolMemberKey(row) === dragged))) cancel();
  }, [dragged, movable, rows]);
  usePointerDragListeners({
    dragRef, activeKey: dragged, onCancel: cancel,
    onMove: (drag, x, y) => {
      const key = targetAt(x, y);
      setTarget(key && key !== drag.member ? key : null);
    },
    onDrop: (drag, x, y) => {
      const key = targetAt(x, y);
      cancel();
      if (key) move(rows.findIndex(row => poolMemberKey(row) === drag.member), rows.findIndex(row => poolMemberKey(row) === key));
    },
  });
  return {
    listRef, dragged, target,
    onKeyDown(event: KeyboardEvent) {
      if (event.key === "Escape" && dragRef.current) { event.preventDefault(); cancel(); }
    },
    handle(member: string) {
      return {
        onPointerDown(event: PointerEvent<HTMLButtonElement>) {
          if (!movable || !event.isPrimary || event.button !== 0 || dragRef.current) return;
          event.preventDefault();
          event.currentTarget.focus();
          event.currentTarget.setPointerCapture(event.pointerId);
          dragRef.current = { member, pointerId: event.pointerId, clientX: event.clientX, clientY: event.clientY };
          setDragged(member);
        },
        onLostPointerCapture(event: PointerEvent<HTMLButtonElement>) {
          if (dragRef.current?.pointerId === event.pointerId) cancel();
        },
      };
    },
  };
}

/** Rows arrive in display order. Storage, revision checks and inventory belong to the caller. */
export function RotationEditor({ mode, rows, capabilities, onEdit, disabled = false, saving = false,
  labels, orderActionsClass, OrderButton, ShareSwitch, feedback, strategyControls, empty }: Props) {
  const manual = usesManualOrder(mode);
  const shares = capabilities.requestShares && usesRequestShares(mode);
  const limits = capabilities.concurrencyLimits;
  const minute = capabilities.minuteLimits;
  const fields: PoolMemberControl[] = [];
  if (shares) fields.push("weight");
  if (limits) fields.push("maxConcurrency");
  if (minute) fields.push("requestsPerMinute");
  const selected = rotationModeName(mode);
  const listLabel = manual ? labels.order : labels.members;
  const movable = manual && !disabled && !saving;
  function move(from: number, to: number) {
    if (!movable) return;
    const edit = rotationMove(rows, from, to);
    if (edit) onEdit(edit);
  }
  const drag = useRotationDrag(rows, movable, move);
  const choices = rotationStrategies.filter(choice => capabilities.strategies[choice] !== "hidden");
  const enabled = choices.filter(choice => !disabled && capabilities.strategies[choice] === "enabled");
  const tabStop = enabled.find(choice => rotationModeName(choice) === selected) ?? enabled[0];
  const choose = (choice: PoolRotationStrategy) => {
    // The weighted variant shares its radio with round robin. Only the switch changes the variant.
    if (enabled.includes(choice) && rotationModeName(choice) !== selected) onEdit({ type: "mode", mode: choice });
  };
  const navigate = (event: KeyboardEvent<HTMLButtonElement>, choice: PoolRotationStrategy) => {
    const index = rotationChoiceIndex(event.key, enabled.indexOf(choice), enabled.length);
    const next = index === undefined ? undefined : enabled[index];
    if (!next) return;
    event.preventDefault();
    choose(next);
    event.currentTarget.parentElement?.querySelectorAll<HTMLButtonElement>('[role="radio"]')[choices.indexOf(next)]?.focus();
  };

  return <div className="pool-routing-editor" data-manual-order={manual || undefined} data-request-shares={shares || undefined}
    data-member-limits={limits || undefined} data-minute-limits={minute || undefined} aria-busy={saving} onKeyDown={drag.onKeyDown}>
    <aside className="pool-routing-strategy" aria-label={labels.strategy}>
      <h3>{labels.strategy}</h3>
      <div className="pool-routing-modes" role="radiogroup" aria-label={labels.strategy} aria-orientation="vertical">
        {choices.map(choice => {
          const id = rotationModeName(choice);
          const label = labels.mode(id);
          return <button key={id} type="button" role="radio" data-mode={id} aria-label={label} aria-checked={id === selected}
            tabIndex={choice === tabStop ? 0 : -1} disabled={!enabled.includes(choice)}
            onKeyDown={event => navigate(event, choice)} onClick={() => choose(choice)}>
            {icons[choice]}<span>{label}</span>
          </button>;
        })}
      </div>
      {capabilities.requestShares && selected === "roundRobin" && <label className="pool-routing-shares">
        <span>{labels.weighted}</span>
        <ShareSwitch label={labels.weighted} checked={mode === "weighted_round_robin"} disabled={!enabled.includes("round_robin")}
          onChange={checked => onEdit({ type: "mode", mode: checked ? "weighted_round_robin" : "round_robin" })} />
      </label>}
      {strategyControls}
    </aside>
    <div className="pool-routing-content">
      {feedback}
      <section className="pool-routing-members">
        <div className="pool-routing-columns">
          <div className="pool-routing-members-heading"><h3>{listLabel}</h3><span>{rows.length}</span></div>
          {fields.map(field => field === "requestsPerMinute"
            ? <span key={field} data-relay-tooltip={labels[field]} aria-label={labels[field]}>{labels.minuteHeading}</span>
            : <span key={field} aria-hidden>{labels[field]}</span>)}
          {manual && <span aria-hidden />}
        </div>
        <div className="pool-routing-order" ref={drag.listRef} role="list" aria-label={listLabel}>
          {rows.map((row, index) => {
            const key = poolMemberKey(row);
            const { name, statusLabel } = row;
            const kind = labels[row.kind];
            const load = row.load && [labels.load(row.load.active, row.load.slots),
              row.load.pressure && labels.pressure(row.load.pressure)].filter(Boolean).join(" · ");
            return <div key={key} role="listitem" className="pool-routing-member" data-member-id={key} data-status={row.status}
              data-dragging={drag.dragged === key || undefined} data-drop-target={drag.target === key || undefined}>
              <span className="pool-routing-avatar" data-status={row.tone} data-enabled={row.enabled || undefined} role="img"
                tabIndex={0} aria-label={statusLabel ?? kind} aria-description={statusLabel ? kind : undefined}
                data-relay-tooltip={statusLabel ? `${kind} · ${statusLabel}` : kind} data-relay-tooltip-press>{icons[row.kind]}</span>
              <div className="pool-routing-identity">
                {manual && <>
                  <button type="button" className="pool-routing-handle" disabled={!movable} aria-label={labels.reorder(name)}
                    data-relay-tooltip={labels.reorder(name)} {...drag.handle(key)}>{icons.grip}</button>
                  <span className="pool-routing-rank">{index + 1}</span>
                </>}
                <span className="pool-routing-name">
                  <strong data-relay-tooltip={name} data-relay-tooltip-press>{name}</strong>
                  {load && <small data-relay-tooltip={load} data-relay-tooltip-press>{load}</small>}
                </span>
              </div>
              {fields.map(field => <RotationNumber key={field} field={field} row={row}
                labels={labels} disabled={disabled} saving={saving} onEdit={onEdit} />)}
              {manual && <div className={orderActionsClass ? `pool-routing-order-actions ${orderActionsClass}` : "pool-routing-order-actions"}>
                <OrderButton label={labels.moveUp(name)} icon={icons.up} disabled={!movable || index === 0} onClick={() => move(index, index - 1)} />
                <OrderButton label={labels.moveDown(name)} icon={icons.down} disabled={!movable || index === rows.length - 1} onClick={() => move(index, index + 1)} />
              </div>}
            </div>;
          })}
        </div>
        {!rows.length && empty}
      </section>
    </div>
  </div>;
}
