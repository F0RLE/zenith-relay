import "@/components/owner-switch.css";

export function CatalogSwitch({ label, description, hint, enabled, mixed, disabled, group, change }: {
  label: string; enabled: boolean; mixed?: boolean | undefined; disabled?: boolean | undefined;
  group?: boolean; description?: string | undefined; hint?: string | undefined; change: (enabled: boolean) => void;
}) {
  return <label className="owner-catalog-switch" data-relay-tooltip={hint ?? label}>
    <input type="checkbox" role={group ? "checkbox" : "switch"} className="owner-member-switch"
      ref={node => { if (node) node.indeterminate = !!mixed; }} aria-label={label} aria-describedby={description} data-relay-tooltip={hint ?? label}
      checked={enabled} disabled={disabled} onChange={event => {
        // The DOM clears indeterminate on click, including while a write is pending.
        if (mixed) event.currentTarget.indeterminate = true;
        change(event.currentTarget.checked);
      }} />
  </label>;
}
