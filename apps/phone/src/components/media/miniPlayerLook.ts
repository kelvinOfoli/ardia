import { liftedInk, PLATE_CONTRAST, PLATE_INK as READABLE_PLATE_INK } from "../../lib/readableInk.ts";

export type MiniPlayerGlyphWeight = "medium" | "semibold";

export const MINI_PLAYER_GLYPH = { size: 18, weight: "medium", stroke: 1, box: 26 } as const;

export const SYMBOL_STROKE_AT_18: Record<MiniPlayerGlyphWeight, number> = { medium: 1.0, semibold: 1.15 };

const OUTLINED: Record<string, { pointSize: number; weight: MiniPlayerGlyphWeight }> = {
  "pip.enter": { pointSize: 15.6, weight: "semibold" },
  "pip.exit": { pointSize: 15.6, weight: "semibold" },
  xmark: { pointSize: 18, weight: "medium" },
};

const SKIP = { pointSize: 15.8, weight: "semibold" } as const;

export const isOutlinedMiniPlayerGlyph = (glyph: string) => glyph in OUTLINED || /^go(forward|backward)\.\d+$/.test(glyph);

export const miniPlayerGlyph = (glyph: string): { pointSize: number; weight: MiniPlayerGlyphWeight } =>
  OUTLINED[glyph] ?? (/^go(forward|backward)\.\d+$/.test(glyph) ? SKIP : { pointSize: MINI_PLAYER_GLYPH.size, weight: MINI_PLAYER_GLYPH.weight });

export const miniPlayerGlyphStroke = (glyph: string) => {
  const { pointSize, weight } = miniPlayerGlyph(glyph);
  return (pointSize / 18) * SYMBOL_STROKE_AT_18[weight];
};

const MATERIAL_GLYPHS: Readonly<Record<string, string>> = { "play.fill": "mediaPlay", "pause.fill": "mediaPause", "backward.fill": "mediaPrevious", "forward.fill": "mediaNext", xmark: "xmark" };

export const materialMiniPlayerGlyph = (glyph: string): string | null => {
  const skip = /^go(forward|backward)\.(10|15|30)$/.exec(glyph);
  if (skip) return `${skip[1] === "forward" ? "mediaForward" : "mediaBack"}${skip[2]}`;
  return MATERIAL_GLYPHS[glyph] ?? null;
};

export const concentricArtCorners = (outerRadius: number, inset: number, inner: number) => ({ borderTopLeftRadius: Math.max(outerRadius - inset, inner), borderBottomLeftRadius: Math.max(outerRadius - inset, inner), borderTopRightRadius: inner, borderBottomRightRadius: inner });

export const miniPlayerDark = (isPrivate: boolean, barDark: boolean | null, themeDark: boolean) => isPrivate || (barDark ?? themeDark);

const PLATE_INK = { light: { foreground: READABLE_PLATE_INK.onLight, secondary: "rgba(0,0,0,0.5)", edge: "rgba(0,0,0,0.12)" }, dark: { foreground: READABLE_PLATE_INK.onDark, secondary: "rgba(255,255,255,0.5)", edge: "rgba(255,255,255,0.12)" } } as const;

export const miniPlayerInk = (dark: boolean) => {
  const base = dark ? PLATE_INK.dark : PLATE_INK.light;
  return { foreground: liftedInk(base.foreground, dark, PLATE_CONTRAST), secondary: liftedInk(base.secondary, dark, PLATE_CONTRAST), edge: base.edge };
};
