import type { ReactNode } from "react";
import { Search } from "../ui/Icons";
import { MemberModelGroup } from "./MemberModelGroup";
import { modelIdKey, type ModelGroup } from "./modelCatalog";
import { filterMemberModelGroups } from "./modelSelection";

type Controls = {
  enabled: (model: string) => boolean | undefined;
  disabled: boolean;
  change: (models: readonly string[], allowed: boolean) => void;
};

/** Search narrows the visible rows, never the set affected by a group toggle. */
export function MemberModelList({ groups, search, onSearch, controls, labels, classes,
  notice, locale, showEmptyHeading = false }: {
  groups: readonly ModelGroup<string>[];
  search: string;
  onSearch: (value: string) => void;
  controls?: Controls | undefined;
  labels: {
    title: string; search: string; other: string; empty: string; noResults: string;
    allowGroup: (group: string) => string; allowModel: (model: string) => string;
  };
  classes: { headingClass: string; searchClass: string; groupClass: string; toggleClass: string; emptyClass: string; readonlyClass?: string };
  notice?: ReactNode; locale?: string; showEmptyHeading?: boolean;
}) {
  const visible = filterMemberModelGroups(groups, search);
  const totalModels = groups.reduce((total, group) => total + group.models.length, 0);
  const searching = !!modelIdKey(search);
  const format = (count: number) => locale ? count.toLocaleString(locale) : String(count);
  const enabledCount = (ids: readonly string[]) =>
    controls ? ids.reduce((total, model) => total + (controls.enabled(model) ? 1 : 0), 0) : 0;
  const count = (total: number, enabled: number) => controls ? `${format(enabled)} / ${format(total)}` : format(total);
  const rows = (ids: readonly string[]) => <ul>{ids.map(model => {
    const allowed = controls?.enabled(model);
    const label = allowed === undefined ? undefined : labels.allowModel(model);
    return <li key={model} data-member-model-id={model} data-enabled={allowed}>{controls && allowed !== undefined
      ? <label><code>{model}</code><input type="checkbox" role="switch" className={classes.toggleClass}
        aria-label={label} data-relay-tooltip={label} checked={allowed} disabled={controls.disabled}
        onChange={event => controls.change([model], event.currentTarget.checked)} /></label>
      : <code className={classes.readonlyClass}>{model}</code>}</li>;
  })}</ul>;
  return <>
    {(showEmptyHeading || totalModels > 0) && <div className={classes.headingClass}>
      <strong>{labels.title}</strong><span>{count(totalModels, groups.reduce((sum, group) => sum + enabledCount(group.models), 0))}</span>
    </div>}
    {notice}
    {totalModels > 6 && <label className={classes.searchClass}><Search />
      <input type="search" aria-label={labels.search} placeholder={labels.search} value={search}
        onChange={event => onSearch(event.currentTarget.value)} />
    </label>}
    {!visible.length ? <p className={classes.emptyClass} role="status">{totalModels ? labels.noResults : labels.empty}</p>
      : !controls && visible.length === 1 && visible[0]?.provider === "other"
        ? <div className={classes.groupClass}>{rows(visible[0].visibleModels)}</div>
        : visible.map(group => {
          const name = group.provider === "other" ? labels.other : group.label;
          const enabled = enabledCount(group.models);
          const total = group.models.length;
          return <MemberModelGroup key={`${group.id}:${searching}`} className={classes.groupClass}
            provider={group.provider} name={name} count={count(total, enabled)}
            selection={controls && {
              label: labels.allowGroup(name), switchClassName: classes.toggleClass, enabled, total,
              disabled: controls.disabled, change: allowed => controls.change(group.models, allowed),
            }}>
            {rows(group.visibleModels)}
          </MemberModelGroup>;
        })}
  </>;
}
