import type { ModelRates } from "../models/model";
import type { ImagePrice } from "../models/PriceTable";

const previewDiscount = 97;
const estimated = (rate: number) => String(Number((rate * (100 - previewDiscount) / 100).toFixed(12)));
const openAI = "https://developers.openai.com/api/docs/pricing";
const anthropic = "https://platform.claude.com/docs/en/about-claude/pricing";
const haiku = "https://www.anthropic.com/claude-haiku-5-5#pricing";
const google = "https://ai.google.dev/gemini-api/docs/pricing";
const xai = "https://docs.x.ai/developers/pricing";

type CacheRates = Pick<ModelRates, "cacheRead" | "cacheWrite" | "cacheWrite5m" | "cacheWrite1h">;

function tokens(model: string, input: number, output: number, source: string, cache?: CacheRates) {
  return { model, rates: { input: estimated(input), output: estimated(output), ...cache }, official: {
    rates: { input: String(input), output: String(output) }, source,
    savings: { input: previewDiscount, output: previewDiscount },
  } };
}

function openAITokens(model: string, input: number, output: number) {
  const row = tokens(model, input, output, openAI);
  // Demo only: cache reads cost a tenth of input; writes use the input rate.
  return { ...row, rates: { ...row.rates, cacheRead: estimated(input / 10), cacheWrite: row.rates.input } };
}

export const imageSizes = { "1K": 1024, "2K": 2048 } as const;
export type ImageResolution = keyof typeof imageSizes;
type ImageRates = { "1K": number; "2K"?: number };
type PreviewImage = { model: string; source: string; prices: ImageRates };

export function imageRows(models: readonly PreviewImage[], resolution: ImageResolution): ImagePrice[] {
  return models.flatMap(({ model, source, prices }) => {
    const rate = prices[resolution];
    return rate === undefined ? [] : [{ model, image: { official: String(rate), relay: estimated(rate), source, savings: previewDiscount } }];
  });
}

// GPT-Image-2.6 calculator: square, low quality, output tokens only.
const gptImage26Output = { "1K": 823 * 30 / 1_000_000, "2K": 1667 * 30 / 1_000_000 };
const imageCalculator = "https://developers.openai.com/api/docs/guides/image-generation#calculating-costs";

// Standard, uncached provider rates checked 2026-11-22. Only used in local preview.
const carbonAndArgonInput = Date.now() < Date.UTC(2026, 11, 1) ? 2 : 4;
const geminiFlashInput = Date.now() < Date.UTC(2027, 0, 1) ? 0.75 : 1.5;
const openAIText = [
  ["gpt-6.2-astra", 8, 40, 16, 60], ["gpt-6-astra", 10, 50, 20, 75],
  ["gpt-6.2-sol", 2, 10, 4, 15], ["gpt-6.1-sol", 2, 10, 4, 15],
  ["gpt-6-sol", 2, 10, 4, 15], ["gpt-5.6-sol", 4, 20, 8, 30],
  ["gpt-6.1-terra", 1, 5, 2, 7.5], ["gpt-5.6-terra", 2, 12, 4, 18],
  ["gpt-6-luna", 0.1, 0.5, 0.2, 0.75], ["gpt-5.6-luna", 0.2, 1.2, 0.4, 1.8],
] as const;

const grokText = [
  ["grok-4.7", 2, 6, 4, 12], ["grok-4.6", 2, 6, 4, 12],
  ["grok-4.5", 2, 6, 4, 12], ["grok-4.3", 1.25, 2.5, 2.5, 5],
] as const;

export const previewGroups = {
  text: [
    { provider: "OpenAI", unit: "landing.priceUnit", note: "landing.openAITextNote",
      threshold: 272_000, longNote: "landing.openAILongNote",
      rows: openAIText.map(([model, input, output]) => openAITokens(model, input, output)),
      longRows: openAIText.map(([model, , , input, output]) => openAITokens(model, input, output)),
    },
    { provider: "Anthropic", unit: "landing.priceUnit", note: "landing.claudeTextNote",
      threshold: 100_000, longNote: "landing.claudeLongNote",
      longRows: [tokens("claude-haiku-5-5", 0.5, 2.5, haiku)], rows: [
      tokens("claude-fable-5-2", 8, 40, anthropic, { cacheRead: "0.024", cacheWrite5m: "0.3", cacheWrite1h: "0.48" }),
      tokens("claude-opus-5-5", 4, 20, anthropic),
      tokens("claude-sonnet-5-5", 2, 10, anthropic), tokens("claude-haiku-5-5", 0.1, 0.5, haiku),
      tokens("claude-fable-5-1", 10, 50, anthropic), tokens("claude-opus-5", 5, 25, anthropic),
      tokens("claude-sonnet-5", 2, 10, anthropic), tokens("claude-haiku-4-5", 1, 5, anthropic),
    ] },
    { provider: "Google", unit: "landing.priceUnit", rows: [
      ...["gemini-4-carbon", "gemini-4-argon"].map(model =>
        tokens(model, carbonAndArgonInput, carbonAndArgonInput * 5, `${google}#${model}`)),
      tokens("gemini-4-neon", 3, 15, `${google}#gemini-4-neon`),
      tokens("gemini-4-hydrogen", 1.5, 7.5, `${google}#gemini-4-hydrogen`),
      ...["gemini-3.8-flash", "gemini-3.6-flash"].map(model =>
        tokens(model, geminiFlashInput, geminiFlashInput * 5, `${google}#${model}`)),
      tokens("gemini-3.5-flash-lite", 0.3, 2.5, `${google}#gemini-3.5-flash-lite`),
    ] },
    { provider: "xAI", unit: "landing.priceUnit", note: "landing.grokShortNote",
      threshold: 200_000, longIncludesThreshold: true, longNote: "landing.grokLongNote",
      rows: grokText.map(([model, input, output]) => tokens(model, input, output, xai)),
      longRows: grokText.map(([model, , , input, output]) => tokens(model, input, output, xai)),
    },
  ],
  images: [
    { provider: "OpenAI", unit: "landing.openAIImageUnit", note: "landing.openAIImageNote",
      images: ["gpt-image-2.6-sunburst", "gpt-image-2.6-flare"].map(model => ({ model, source: imageCalculator, prices: gptImage26Output })),
    },
    { provider: "Google", unit: "landing.imageUnit", note: "landing.imageNote", images: [
      { model: "gemini-nano-banana-2.1", source: `${google}#gemini-nano-banana-2.1`, prices: { "1K": 0.0336, "2K": 0.0504 } },
      { model: "gemini-3-pro-image", source: `${google}#gemini-3-pro-image`, prices: { "1K": 0.134, "2K": 0.134 } },
      { model: "gemini-3.1-flash-image", source: `${google}#gemini-3.1-flash-image`, prices: { "1K": 0.067, "2K": 0.101 } },
      { model: "gemini-3.1-flash-lite-image", source: `${google}#gemini-3.1-flash-lite-image`, prices: { "1K": 0.0336 } },
    ] },
  ],
} as const;
