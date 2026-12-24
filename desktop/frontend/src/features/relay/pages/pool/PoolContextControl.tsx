import { useCallback, useEffect, useRef } from "react";
import { Maximize, Minimize, Settings } from "@shared/ui/Icons";
import { useTranslation } from "react-i18next";
import type { ModelContextPolicy } from "@/features/relay/api/types";
import type { ModelContextLimits, ModelSummary } from "@/features/relay/api/types/model";
import { useRefreshSafeDraft } from "@/features/relay/hooks/useRefreshSafeDraft";

export function PoolContextControl({
  value,
  limits,
  origin,
  resetRevision,
  disabled,
  saving,
  onChange,
  className = "",
}: {
  value: ModelContextPolicy;
  limits: ModelContextLimits;
  origin?: NonNullable<ModelSummary["context"]>["origin"];
  resetRevision: number;
  disabled: boolean;
  saving: boolean;
  onChange: (value: ModelContextPolicy) => void;
  className?: string;
}) {
  const { t, i18n } = useTranslation();
  const { maximumTokens, customMinTokens, customMaxTokens, shortTokens, extendedTokens } = limits;
  const presetTokens = { short: shortTokens, extended: extendedTokens };
  const selectedTokens = value.mode === "custom" ? value.tokens : presetTokens[value.mode];
  const customAvailable = customMaxTokens >= customMinTokens;
  const customSeed = Math.min(customMaxTokens, Math.max(customMinTokens, selectedTokens ?? customMinTokens));
  const number = (tokens: number) => tokens.toLocaleString(i18n.language);
  const maximum = maximumTokens === null ? t("pool.contextPolicies.maximumUnknown") : t("pool.contextPolicies.maximum", { tokens: number(maximumTokens) });
  const source = origin ? ` · ${t(`models.profile.origin.${origin}`)}` : "";
  const controlRef = useRef<HTMLDivElement>(null);
  const groupRef = useRef<HTMLDivElement>(null);
  const cancelBlur = useRef(false);
  const selectedKey = value.mode;
  const savedTokens = value.mode === "custom" ? value.tokens : customSeed;
  const [customTokens, setCustomTokens] = useRefreshSafeDraft(String(savedTokens), selectedKey);
  const parsedTokens = Number(customTokens);
  const customTokensValid = Number.isInteger(parsedTokens) && parsedTokens >= customMinTokens && parsedTokens <= customMaxTokens;
  const range = t("pool.contextPolicies.customTokensRange", { min: number(customMinTokens), max: number(customMaxTokens) });
  const submittedTokens = useRef(savedTokens);
  const previousReset = useRef(resetRevision);
  const onChangeRef = useRef(onChange);
  onChangeRef.current = onChange;
  const commitCustomTokens = useCallback(() => {
    if (!disabled && selectedKey === "custom" && customTokensValid && parsedTokens !== submittedTokens.current) {
      submittedTokens.current = parsedTokens;
      onChangeRef.current({ mode: "custom", tokens: parsedTokens });
    }
  }, [selectedKey, disabled, customTokensValid, parsedTokens]);
  useEffect(() => {
    const submitted = submittedTokens.current;
    submittedTokens.current = savedTokens;
    if (previousReset.current !== resetRevision) {
      setCustomTokens((draft) => Number(draft) === submitted ? String(savedTokens) : draft);
      previousReset.current = resetRevision;
    }
  }, [selectedKey, savedTokens, resetRevision]);
  useEffect(() => {
    if (selectedKey !== "custom" || disabled || !customTokensValid || parsedTokens === submittedTokens.current) return;
    const timer = window.setTimeout(commitCustomTokens, 450);
    return () => window.clearTimeout(timer);
  }, [selectedKey, disabled, customTokensValid, parsedTokens, commitCustomTokens]);
  const options = [
    { policy: "short" as const, icon: Minimize, label: t("pool.contextPolicies.short") },
    { policy: "extended" as const, icon: Maximize, label: t("pool.contextPolicies.extended") },
    { policy: "custom" as const, icon: Settings, label: t("pool.contextPolicies.custom") },
  ];
  useEffect(() => {
    const group = groupRef.current;
    if (!controlRef.current?.contains(document.activeElement)) return;
    if (!group) return;
    group.querySelector<HTMLButtonElement>("[aria-checked='true']")?.focus();
  }, [selectedKey]);
  const move = (offset: number) => {
    const index = options.findIndex(({ policy }) => policy === selectedKey);
    const next = options[Math.min(options.length - 1, Math.max(0, index + offset))];
    if (next?.policy === "custom" && !customAvailable) return;
    if (next && next.policy !== selectedKey && !disabled) onChange(next.policy === "custom"
      ? { mode: "custom", tokens: customSeed }
      : { mode: next.policy });
  };
  return <div
    ref={controlRef}
    className={`pool-context-control pool-model-control${className ? ` ${className}` : ""}`}
    aria-busy={saving}
    data-context-policy={selectedKey}
  >
    <div
      ref={groupRef}
      className="pool-context-options"
      role="radiogroup"
      aria-label={t("pool.context")}
      onKeyDown={(event) => {
        if (disabled) return;
        if (event.key === "ArrowRight" || event.key === "ArrowDown") { event.preventDefault(); move(1); }
        else if (event.key === "ArrowLeft" || event.key === "ArrowUp") { event.preventDefault(); move(-1); }
        else if (event.key === "Home") { event.preventDefault(); onChange({ mode: "short" }); }
        else if (event.key === "End") {
          event.preventDefault();
          onChange(customAvailable ? { mode: "custom", tokens: customSeed } : { mode: "extended" });
        }
      }}
    >
      {options.map(({ policy, icon: Icon, label }) => {
        const active = policy === selectedKey;
        return <button
          key={policy}
          type="button"
          role="radio"
          className={active ? "active" : ""}
          aria-checked={active}
          aria-label={label}
          tabIndex={active ? 0 : -1}
          disabled={disabled || (policy === "custom" && !customAvailable)}
          data-relay-tooltip={`${label} · ${(policy === "custom" ? customSeed : presetTokens[policy])?.toLocaleString(i18n.language) ?? t("pool.contextPolicies.unknown")} ${t("pool.contextPolicies.tokens")}`}
          onClick={() => {
            if (disabled || policy === selectedKey) return;
            onChange(policy === "custom" ? { mode: policy, tokens: customSeed } : { mode: policy });
          }}
        ><Icon aria-hidden /></button>;
      })}
    </div>
    <div className="pool-context-budget" data-relay-tooltip={maximum + source}>
    {value.mode === "custom" ? <><input
      aria-label={t("pool.contextPolicies.customTokens")}
      data-relay-tooltip={range + source}
      aria-invalid={!customTokensValid}
      aria-description={customTokensValid ? undefined : range}
      className="pool-context-token-input"
      type="number"
      min={customMinTokens}
      max={customMaxTokens}
      step={1}
      value={customTokens}
      disabled={disabled}
      onChange={(event) => setCustomTokens(event.currentTarget.value)}
      onBlur={() => {
        if (cancelBlur.current) cancelBlur.current = false;
        else commitCustomTokens();
      }}
      onKeyDown={(event) => {
        if (event.key === "Enter") {
          event.preventDefault();
          commitCustomTokens();
          event.currentTarget.blur();
        } else if (event.key === "Escape") {
          event.preventDefault();
          event.stopPropagation();
          cancelBlur.current = true;
          submittedTokens.current = value.tokens;
          setCustomTokens(String(value.tokens));
          event.currentTarget.blur();
        }
      }}
    />{customTokensValid && <strong aria-hidden="true" className="pool-context-token-value pool-context-token-preview">{number(parsedTokens)}</strong>}</> : <strong className="pool-context-token-value">{selectedTokens === null ? t("pool.contextPolicies.unknown") : number(selectedTokens)}</strong>}
    </div>
  </div>;
}
