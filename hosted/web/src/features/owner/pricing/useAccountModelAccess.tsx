import { useLayoutEffect, useRef, useState } from "react";
import { SelectionControl } from "@shared/ui/SelectionCheck";
import { saveMemberRules, type AccountSaleQuote } from "@/api/accounts/localAccounts";
import { ControlError, type createControlReadGate } from "@/api/control";
import { redirectOnOwnerUnauthorized } from "@/api/owner/ownerNavigation";
import { useLocale } from "@/i18n/LocaleProvider";
import type { MessageKey } from "@/i18n/types";
import { useResourceSelection } from "../connections/useResourceSelection";
import { CatalogSwitch } from "../models/CatalogSwitch";
import { PoolBulkActions } from "../pool/PoolWorkspace";
import type { AccountSupplyContext } from "./AccountSupply";

export function useAccountModelAccess({ accounts, multiple, model, csrf, disabled, gate, editPricing, refresh }: {
  accounts: AccountSaleQuote[]; multiple: boolean; model: string; csrf: string; disabled: boolean;
  gate: ReturnType<typeof createControlReadGate>; editPricing: AccountSupplyContext["editPricing"]; refresh: () => void;
}) {
  const { t } = useLocale();
  const [busy, setBusy] = useState(false);
  const [errors, setErrors] = useState(new Map<string, MessageKey>());
  const editable = accounts.filter(row => row.settings);
  const selection = useResourceSelection(editable);
  const blocked = disabled || busy;
  const lastSwitch = useRef<HTMLInputElement | null>(null);
  useLayoutEffect(() => {
    if (blocked || !lastSwitch.current) return;
    if (document.activeElement === document.body) lastSwitch.current.focus({ preventScroll: true });
    lastSwitch.current = null;
  }, [blocked]);

  async function apply(rows: AccountSaleQuote[], allowed: boolean) {
    if (blocked || !rows.length || !gate.startWrite()) return;
    const failures = new Map(errors);
    for (const row of rows) failures.delete(row.id);
    const done = new Set<string>();
    setBusy(true);
    setErrors(new Map(failures));
    try {
      await editPricing(async () => {
        // Each member has its own optimistic revision. Never send a stale price draft
        // or repeat successful changes when just one member conflicts.
        for (const row of rows) {
          if (!row.settings) continue;
          try {
            if (row.allowed !== allowed) {
              await saveMemberRules(csrf, row.id, row.settings, [{ model, allowed }]);
            }
            done.add(row.id);
          } catch (error) {
            if (!(error instanceof ControlError && [404, 409].includes(error.status))) throw error;
            failures.set(row.id, "catalog.changed");
          }
        }
      });
    } catch (error) {
      if (!redirectOnOwnerUnauthorized(error)) {
        for (const row of rows) if (!done.has(row.id) && !failures.has(row.id))
          failures.set(row.id, "localAccounts.changeFailed");
      }
    } finally {
      selection.deselect([...done]);
      setErrors(failures);
      gate.finishWrite();
      refresh();
      setBusy(false);
    }
  }

  function action(allowed: boolean) {
    return { disabled: blocked || !selection.selected.some(row => row.allowed !== allowed),
      run: () => void apply(selection.selected, allowed) };
  }
  return {
    blocked, clear: selection.clear,
    selection: multiple && editable.length ? {
      count: selection.selected.length, selectable: editable.length, busy, toggleAll: selection.toggleAll, clear: selection.clear,
      actions: <PoolBulkActions modelAccess pause={action(false)} resume={action(true)} />,
    } : undefined,
    controls(row: AccountSaleQuote) {
      const error = errors.get(row.id);
      return {
        selected: multiple && selection.selectedIds.has(row.id),
        select: multiple && row.settings && <SelectionControl label={t("connections.select", { name: row.label })}
          tooltip={t("connections.select", { name: row.label })} checked={selection.selectedIds.has(row.id)}
          disabled={busy} onChange={() => selection.toggle(row.id)} />,
        access: row.allowed !== undefined && <CatalogSwitch label={t("accountPricing.allowModel", { name: row.label })}
          enabled={row.allowed} disabled={blocked} change={value => {
            if (document.activeElement instanceof HTMLInputElement) lastSwitch.current = document.activeElement;
            void apply([row], value);
          }} />,
        error: error && <small role="alert">{t(error)}</small>,
      };
    },
  };
}
