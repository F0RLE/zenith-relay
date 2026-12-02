import { Fragment, useEffect, useState } from "react";
import { OptionMenu } from "../../components/OptionMenu";
import { useLocale } from "../../i18n/LocaleProvider";
import { TokenTariff } from "../models/PriceBreakdown";
import { PricePager, PriceTable, type PriceRow } from "../models/PriceTable";
import { usePricingPageSize } from "../models/PricingBlock";
import { imageRows, imageSizes, previewGroups, type ImageResolution } from "./previewPrices";
import { useProviderRotation } from "./useProviderRotation";
import "./preview-pricing.css";

type ProviderPage = { provider: number; page: number; context: "short" | "long" };
type ProviderMove = { provider: number; direction: "next" | "previous" };
type ProviderDeck = {
  active: ProviderPage;
  turn?: { from: ProviderPage; direction: ProviderMove["direction"] };
  queued?: ProviderMove;
};

const firstPage = (provider = 0): ProviderPage => ({ provider, page: 0, context: "short" });

function showProvider({ active }: ProviderDeck, move: ProviderMove, animate: boolean): ProviderDeck {
  return {
    active: firstPage(move.provider),
    ...(animate && { turn: { from: active, direction: move.direction } }),
  };
}

function settleTurn(deck: ProviderDeck, animate: boolean): ProviderDeck {
  if (!deck.turn) return deck;
  return deck.queued && deck.queued.provider !== deck.active.provider
    ? showProvider(deck, deck.queued, animate) : { active: deck.active };
}

export function PreviewPricing({ name, heading, descriptionId, cabinet = false }: {
  name: string; heading: string; descriptionId?: string;
  cabinet?: boolean;
}) {
  const { t, locale } = useLocale();
  const [kind, setKind] = useState<keyof typeof previewGroups>("text");
  const [{ active, turn }, setDeck] = useState<ProviderDeck>(() => ({ active: firstPage() }));
  const { provider, context } = active;
  const [resolution, setResolution] = useState<ImageResolution>("1K");
  const limit = usePricingPageSize();
  const groups = previewGroups[kind];
  const rotation = useProviderRotation(!cabinet, `${kind}-${provider}`, () => moveProvider(1));
  const { canAnimate } = rotation;
  useEffect(() => {
    if (!canAnimate && turn) setDeck(deck => settleTurn(deck, false));
  }, [canAnimate, turn]);

  function readPage({ provider, page, context }: ProviderPage) {
    const group = groups[provider]!;
    const tiers = "longRows" in group ? group : undefined;
    const long = context === "long" && tiers;
    const rows = "images" in group ? imageRows(group.images, resolution) : long ? long.longRows : group.rows;
    const pages = Math.ceil(rows.length / limit);
    const current = Math.min(page, pages - 1);
    return { group, tiers, long, current, pages, rows: rows.slice(current * limit, (current + 1) * limit) };
  }

  function table({ group, long, rows }: ReturnType<typeof readPage>, selected = false) {
    const unit = "images" in group ? t(group.unit, { size: imageSizes[resolution] }) : t(group.unit);
    const note = long ? t(long.longNote) : "note" in group ? t(group.note) : undefined;
    const tableRows: readonly PriceRow[] = cabinet || group.provider === "OpenAI" ? rows.map(row => ({
      ...row,
      breakdown: {
        label: t("modelCatalog.detailsFor", { name: row.model }),
        unit: "image" in row ? unit : t("modelCatalog.tokenUnit"),
        content: "image" in row ? null : <TokenTariff rates={row.rates} />,
      },
    })) : rows;
    return <PriceTable rows={tableRows} heading={heading}
      description={`${unit}${note ? ` · ${note}` : ""}`}
      {...(selected && descriptionId && { descriptionId })} name={name} preview />;
  }

  const activePage = readPage(active);
  const { group, tiers, current, pages } = activePage;
  const threshold = tiers && new Intl.NumberFormat(locale, { notation: "compact" }).format(tiers.threshold);
  const inclusiveLong = tiers && "longIncludesThreshold" in tiers && tiers.longIncludesThreshold;
  const tabsClass = cabinet ? "relay-tabs" : "pricing-tabs";
  const activeClass = (selected: boolean) => cabinet && selected ? "active" : undefined;

  function updatePage(change: Partial<Pick<ProviderPage, "page" | "context">>) {
    setDeck(deck => ({ ...deck, active: { ...deck.active, ...change } }));
  }

  function moveProvider(step: number) {
    setDeck(deck => {
      const from = deck.queued?.provider ?? deck.active.provider;
      const move: ProviderMove = {
        provider: (from + step + groups.length) % groups.length,
        direction: step > 0 ? "next" : "previous",
      };
      // Fold rapid clicks into the next destination without cutting off the current slide.
      return deck.turn && canAnimate ? { ...deck, queued: move } : showProvider(deck, move, canAnimate);
    });
  }

  const controls = <div className="pricing-controls" ref={rotation.controls}>
      <div className={tabsClass} role="group" aria-label={t("landing.priceKind")}>
        {(["text", "images"] as const).map(key => <button key={key} type="button" className={activeClass(kind === key)} aria-pressed={kind === key}
          onClick={() => { if (kind !== key) { setKind(key); setDeck({ active: firstPage() }); setResolution("1K"); } }}>{t(`landing.kind.${key}`)}</button>)}
      </div>
      {threshold && <div className={`${tabsClass} pricing-context`} role="group" aria-label={t("modelCatalog.context")}>
        {(["short", "long"] as const).map(tier => <button key={tier} type="button" className={activeClass(context === tier)} aria-pressed={context === tier}
          onClick={() => { if (context !== tier) updatePage({ context: tier, page: 0 }); }}>
          {t(inclusiveLong ? `landing.grokContext.${tier}` : `modelCatalog.${tier}Context`, { tokens: threshold })}
        </button>)}
      </div>}
      {kind === "images" && <div className={`${tabsClass} pricing-context`} role="group" aria-label={t("landing.imageResolution")}>
        {(["1K", "2K"] as const).map(size => <button key={size} type="button" className={activeClass(resolution === size)} aria-pressed={resolution === size}
          onClick={() => { setResolution(size); updatePage({ page: 0 }); }}>{size}</button>)}
      </div>}
      {!cabinet && kind === "text" && !threshold && <div className="pricing-context" aria-hidden="true" />}
      {cabinet ? <OptionMenu label={t("modelStatus.companies")} value={String(provider)} triggerClassName="model-company-trigger"
        options={groups.map((item, index) => ({ value: String(index), label: item.provider }))}
        onChange={value => { if (Number(value) !== provider) setDeck({ active: firstPage(Number(value)) }); }} />
        : <PricePager kind="providers" value={group.provider} move={moveProvider} announce={!rotation.playing} />}
    </div>;
  const pagination = pages > 1 && <PricePager kind="models" value={`${current + 1} / ${pages}`} move={step => updatePage({ page: current + step })}
    atStart={!current} atEnd={current === pages - 1} />;
  return cabinet ? <>{controls}{table(activePage, true)}{pagination}</>
    : <div ref={rotation.panel} className="pricing-preview" data-price-kind={kind} {...rotation.interaction}>
      {controls}
      <div className="pricing-provider-viewport" data-price-direction={turn?.direction}>
        {groups.map((item, index) => {
          const selected = index === provider;
          const outgoing = turn?.from.provider === index ? turn.from : undefined;
          const view = selected ? active : outgoing ?? firstPage(index);
          return <Fragment key={`${kind}-${item.provider}`}>
            <div className="pricing-provider-slide" data-price-slide={selected ? "current" : outgoing ? "leaving" : undefined}
              inert={!selected} aria-hidden={!selected || undefined}
              onAnimationEnd={selected && turn ? event => {
                if (event.target === event.currentTarget && event.animationName === "pricing-provider-enter") {
                  setDeck(deck => settleTurn(deck, canAnimate));
                }
              } : undefined}>
              {table(selected ? activePage : readPage(view), selected)}
            </div>
            {/* A shorter page or context tier must not shrink the shared frame. */}
            {(view.page > 0 || view.context === "long") &&
              <div className="pricing-provider-slide" inert aria-hidden="true">{table(readPage(firstPage(index)))}</div>}
          </Fragment>;
        })}
      </div>
      <div className="pricing-preview-pagination">{pagination}</div>
    </div>;
}
