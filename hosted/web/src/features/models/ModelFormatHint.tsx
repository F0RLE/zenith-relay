import type { ModelFormats } from "@/api/models/catalog";
import { AudioFormat, ImageFormat, TextFormat, VideoFormat } from "@/components/Icons";
import { useLocale } from "@/i18n/LocaleProvider";
import { PriceBreakdown } from "./PriceBreakdown";

const icons = {
  text: TextFormat, image: ImageFormat, audio: AudioFormat, video: VideoFormat, pdf: null,
};
export function ModelFormatHint({ model, formats }: { model: string; formats: ModelFormats }) {
  const { t, locale } = useLocale();
  const labels = {
    text: t("landing.kind.text"), image: t("landing.kind.images"),
    audio: t("landing.formatAudio"), video: t("landing.formatVideo"), pdf: "PDF",
  };
  const sections = (["input", "output"] as const).flatMap(side =>
    formats[side].length ? [{ side, label: t(`modelCatalog.${side}`), values: formats[side] }] : []);
  const list = new Intl.ListFormat(locale, { type: "unit" });
  return <PriceBreakdown anchor="model" breakdown={{
    label: t("landing.modelFormats", { model }),
    description: sections.map(({ label, values }) =>
      `${label}: ${list.format(values.map(format => labels[format]))}`).join(". "),
    content: <dl className="price-model-formats">{sections.map(({ side, label, values }) =>
      <div key={side}>
        <dt>{label}</dt>
        <dd>{values.map(format => {
          const Icon = icons[format];
          return Icon ? <Icon key={format} aria-label={labels[format]} /> : <span key={format}>{labels[format]}</span>;
        })}</dd>
      </div>)}</dl>,
  }}><code><bdi>{model}</bdi></code></PriceBreakdown>;
}
