import en from "./en.json";

export type MessageKey = keyof typeof en;

const catalog: Record<MessageKey, string> = en;

export function t(key: MessageKey): string {
  return catalog[key];
}

export function allMessageKeys(): MessageKey[] {
  return Object.keys(catalog) as MessageKey[];
}
