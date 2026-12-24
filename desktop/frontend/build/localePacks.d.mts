import type { Plugin } from "vite";
import type { TranslationResource } from "../src/i18n/resources";

export function readSharedSections(code: string, watch?: (file: string) => void): Record<string, Record<string, string>>;
export function readLocalePack(code: string, watch?: (file: string) => void): TranslationResource;
export function localePacks(): Plugin;
