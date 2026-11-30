import type { ReactNode } from "react";
import { noticeMarks } from "./noticeMarkup";
import "./notifications.css";

export function NoticeBody({ message, plain = false, interactive = false }: {
  message: string; plain?: boolean; interactive?: boolean;
}) {
  const content: ReactNode[] = [];
  let end = 0;
  for (const mark of plain ? [] : noticeMarks(message)) {
    content.push(message.slice(end, mark.start));
    content.push(mark.kind === "bold" ? <strong key={mark.start}>{mark.text}</strong>
      : interactive ? <a key={mark.start} className="notice-link" href={mark.href}>{mark.text}</a>
        : <span key={mark.start} className="notice-link">{mark.text}</span>);
    end = mark.end;
  }
  content.push(message.slice(end));
  return <p className="notice-message" dir="auto">{content}</p>;
}
