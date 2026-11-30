import type { ReactNode } from "react";
import { Loader2 } from "lucide-react";
import { mergeDescribedBy, useTooltip } from "./tooltip";

type ButtonProps = React.ButtonHTMLAttributes<HTMLButtonElement>;

function TooltipButton({
  children,
  type = "button",
  disabled = false,
  tooltipText,
  showTooltipOnClick = false,
  onClick,
  onMouseEnter,
  onMouseLeave,
  onFocus,
  onBlur,
  onPointerDown,
  ...props
}: ButtonProps & {
  tooltipText?: string | undefined;
  showTooltipOnClick?: boolean;
}) {
  const tooltip = useTooltip<HTMLElement>(tooltipText ?? "");
  const hasTooltip = tooltipText !== undefined;
  const button = <button
    ref={hasTooltip && !disabled ? (node) => { tooltip.anchorRef.current = node; } : undefined}
    type={type}
    {...props}
    aria-describedby={mergeDescribedBy(props["aria-describedby"], tooltip.describedBy)}
    disabled={disabled}
    onClick={showTooltipOnClick ? (event) => { tooltip.showNow(); onClick?.(event); } : onClick}
    onMouseEnter={disabled ? undefined : (event) => { if (hasTooltip) tooltip.show(); onMouseEnter?.(event); }}
    onMouseLeave={disabled ? undefined : (event) => { if (hasTooltip) tooltip.hideAfterHover(); onMouseLeave?.(event); }}
    onFocus={disabled ? undefined : (event) => { if (hasTooltip) tooltip.showAfterFocus(); onFocus?.(event); }}
    onBlur={disabled ? undefined : (event) => { if (hasTooltip) tooltip.hide(); onBlur?.(event); }}
    onPointerDown={disabled ? undefined : (event) => { if (hasTooltip) tooltip.pointerStart(); onPointerDown?.(event); }}
  >
    {children}
  </button>;
  return <>
    {hasTooltip && disabled ? (
      <span
        ref={(node) => { tooltip.anchorRef.current = node; }}
        className="relay-disabled-tooltip-anchor"
        tabIndex={0}
        aria-describedby={tooltip.describedBy}
        onFocus={tooltip.showAfterFocus}
        onBlur={tooltip.hide}
        onMouseEnter={tooltip.show}
        onMouseLeave={tooltip.hideAfterHover}
      >
        {button}
      </span>
    ) : button}
    {hasTooltip ? tooltip.tooltip : null}
  </>;
}

export function Button({
  children,
  icon,
  variant = "secondary",
  busy,
  className,
  title,
  ...props
}: ButtonProps & {
  icon?: ReactNode;
  variant?: "primary" | "secondary" | "ghost" | "danger";
  busy?: boolean;
}) {
  return <TooltipButton
    {...props}
    className={`relay-button ${variant}${className ? ` ${className}` : ""}`}
    disabled={Boolean(busy || props.disabled)}
    tooltipText={title || undefined}
  >
    {busy ? <Loader2 className="spin" aria-hidden /> : icon}<span>{children}</span>
  </TooltipButton>;
}

export function IconButton({
  label,
  icon,
  busy = false,
  className = "",
  title,
  showTooltipOnClick,
  ...props
}: ButtonProps & {
  label: string;
  icon: ReactNode;
  busy?: boolean;
  showTooltipOnClick?: boolean;
}) {
  return <TooltipButton
    aria-label={label}
    {...props}
    className={`relay-icon-button ${className}`.trim()}
    disabled={Boolean(busy || props.disabled)}
    aria-busy={busy || props["aria-busy"]}
    tooltipText={title ?? label}
    showTooltipOnClick={showTooltipOnClick ?? false}
  >
    {busy ? <Loader2 className="spin" aria-hidden /> : icon}
  </TooltipButton>;
}

