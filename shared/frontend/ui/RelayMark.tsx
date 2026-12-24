import { useId } from "react";
import "./relay-mark.css";

const silhouette = "M62 50H162L129 83H42ZM137 173H214L194 206H139.78L130.87 183Z"
  + "M213 43L201 93L120.5 173.5L124 177L136 208L101 194L89 182L65 206L47 209L50 191L74 167L62 155L48 120L79 132L82.5 135.5L163 55Z";
const highlight = "M191 65L180 86L108 158L87 169Z";

export function RelayMark({ className }: { className: string }) {
  const id = useId();
  return <svg className={className} viewBox="32 30 192 192" aria-hidden="true">
    <defs>
      <linearGradient id={`${id}-highlight`} x1="1" y1="0" x2="0" y2="1">
        <stop stopColor="#aeffdc" />
        <stop offset=".55" stopColor="#62f2c6" />
        <stop offset="1" stopColor="#22c9b5" />
      </linearGradient>
      <linearGradient id={`${id}-mint`} x1=".2" y1="0" x2=".82" y2="1">
        <stop stopColor="#b3ffdd" />
        <stop offset=".53" stopColor="#63f1c5" />
        <stop offset="1" stopColor="#22c9b5" />
      </linearGradient>
    </defs>
    <g className="relay-mark-ink">
      <path fill="#0a2732" d={silhouette} />
      <path fill={`url(#${id}-highlight)`} d={highlight} />
    </g>
    <path className="relay-mark-mint" fill={`url(#${id}-mint)`} fillRule="evenodd" d={silhouette + highlight} />
  </svg>;
}
