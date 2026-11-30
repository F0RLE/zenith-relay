import type { Locale } from "./registry";

export const previewNoticeCopy = {
  en: {
    title: "Claude models now cost 15% less",
    message: "Prices fell for **input and output tokens** across the Claude model group.\n[Models and prices](/app/models)",
  },
  ru: {
    title: "Цены на модели Claude снижены на 15%",
    message: "Снизили стоимость **входных и выходных токенов** для всей группы Claude.\n[Модели и тарифы](/app/models)",
  },
  "zh-CN": {
    title: "Claude 模型价格下调 15%",
    message: "Claude 模型组的**输入和输出 token**价格均已下调。\n[模型和价格](/app/models)",
  },
} satisfies Record<Locale, { title: string; message: string }>;
