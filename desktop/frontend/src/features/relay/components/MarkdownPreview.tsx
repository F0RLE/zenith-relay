import { lazy, Suspense } from "react";
import { Loader } from "@shared/ui/Icons";

const MarkdownDescription = lazy(() => import("./MarkdownDescription"));

export function MarkdownPreview({ content }: { content: string }) {
  return <Suspense fallback={<div className="markdown-loading" role="status"><Loader className="spin" /></div>}><MarkdownDescription content={content} /></Suspense>;
}
