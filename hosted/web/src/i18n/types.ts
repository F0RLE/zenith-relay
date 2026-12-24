import type { english } from "./sharedMessages";

export type MessageKey = keyof typeof english;
export type Messages = Record<MessageKey, string>;
export type MessageParams = Readonly<Record<string, string | number>>;
export type Translator = (key: MessageKey, params?: MessageParams) => string;
