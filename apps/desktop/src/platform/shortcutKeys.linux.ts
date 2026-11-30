import { DEFAULT_KEYS as DESKTOP_KEYS } from "./shortcutKeys.desktop.ts";

export * from "./shortcutKeys.desktop.ts";

export const DEFAULT_KEYS: Readonly<Record<string, readonly string[]>> = { ...DESKTOP_KEYS, showHiddenElements: [] };
