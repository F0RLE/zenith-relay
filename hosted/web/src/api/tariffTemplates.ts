import { components, textRate, type Prices } from "./catalog";
import { control, record } from "./control";

export const templateLayers = ["global", "publisher", "model", "variant"] as const;
export type TemplateLayer = typeof templateLayers[number];
type Rates = Partial<Prices>;
export type TariffTemplate = { layer: TemplateLayer; target: string; revision: string; rates: Rates };

const invalid = (): never => { throw new Error("Invalid tariff templates"); };
function parseRates(value: unknown): Rates {
  if (!record(value) || !Object.keys(value).every(key => components.some(component => key === component))) return invalid();
  const rates: Rates = {};
  for (const key of components) {
    if (!Object.hasOwn(value, key)) continue;
    const rate = textRate(value[key]);
    if (rate === null || rate !== value[key]) return invalid();
    rates[key] = rate;
  }
  return rates;
}

export function parseTariffTemplates(data: Record<string, unknown>) {
  const values = data.layers;
  if (!Array.isArray(values) || values.length < 3 || values.length > 4) return invalid();
  let previous = -1;
  const layers = values.map((value): TariffTemplate => {
    if (!record(value) || typeof value.target !== "string" || value.target.length > 160
      || typeof value.revision !== "string" || !/^(0|[1-9]\d{0,18})$/.test(value.revision)) return invalid();
    const index = templateLayers.findIndex(layer => layer === value.layer);
    if (index <= previous) return invalid();
    previous = index;
    return { layer: templateLayers[index]!, target: value.target, revision: value.revision, rates: parseRates(value.rates) };
  });
  return { layers, resolved: parseRates(data.resolved) };
}

const path = (id: string) => `admin/models/${id}/tariff-templates`;
export const readTariffTemplates = async (id: string, signal?: AbortSignal) =>
  parseTariffTemplates(await control(path(id), signal ? { signal } : undefined));

export async function saveTariffTemplate(id: string, csrf: string, { layer, target, revision }: TariffTemplate, rates: Rates) {
  const result = await control(path(id), {
    method: "PUT", headers: { "Content-Type": "application/json", "X-Relay-CSRF": csrf },
    body: JSON.stringify({ layer, target, expected_revision: revision, rates }),
  });
  if (result.applied !== true) return invalid();
}
