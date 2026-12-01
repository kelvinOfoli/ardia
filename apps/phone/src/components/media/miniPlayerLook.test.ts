import assert from "node:assert/strict";
import { test } from "node:test";
import { inkContrastOnPlate, READABLE_TEXT } from "../../lib/readableInk.ts";
import { readFileSync } from "node:fs";
import { concentricArtCorners, isOutlinedMiniPlayerGlyph, materialMiniPlayerGlyph, MINI_PLAYER_GLYPH, miniPlayerDark, miniPlayerGlyph, miniPlayerGlyphStroke, miniPlayerInk } from "./miniPlayerLook.ts";

const OUTLINED = ["gobackward.15", "goforward.15", "goforward.30", "pip.enter", "pip.exit", "xmark"];

test("every outlined mini player glyph draws the same stroke", () => {
  for (const glyph of OUTLINED) {
    assert.equal(isOutlinedMiniPlayerGlyph(glyph), true, glyph);
    assert.ok(Math.abs(miniPlayerGlyphStroke(glyph) - MINI_PLAYER_GLYPH.stroke) <= 0.03, `${glyph} strokes ${miniPlayerGlyphStroke(glyph).toFixed(2)} pt`);
  }
});

test("filled glyphs keep the base size and weight", () => {
  for (const glyph of ["pause.fill", "play.fill", "forward.fill", "backward.fill"]) {
    assert.equal(isOutlinedMiniPlayerGlyph(glyph), false, glyph);
    assert.deepEqual(miniPlayerGlyph(glyph), { pointSize: MINI_PLAYER_GLYPH.size, weight: MINI_PLAYER_GLYPH.weight });
  }
});

test("artwork corners follow the capsule's end on the left and stay small on the right", () => {
  assert.deepEqual(concentricArtCorners(28, 8, 10), { borderTopLeftRadius: 20, borderBottomLeftRadius: 20, borderTopRightRadius: 10, borderBottomRightRadius: 10 });
  assert.deepEqual(concentricArtCorners(15, 4, 6), { borderTopLeftRadius: 11, borderBottomLeftRadius: 11, borderTopRightRadius: 6, borderBottomRightRadius: 6 });
  assert.equal(concentricArtCorners(8, 6, 4).borderTopLeftRadius, 4);
});

test("the mini player takes the page bar's tone while browsing, so its lens is never clamped dark over a light page", () => {
  assert.equal(miniPlayerDark(false, false, true), false);
  assert.equal(miniPlayerDark(false, true, false), true);
  assert.equal(miniPlayerDark(false, null, true), true);
  assert.equal(miniPlayerDark(false, null, false), false);
  assert.equal(miniPlayerDark(true, false, false), true);
});

test("the mini player's title, channel and close read at 4.5:1 over every shade its glass may show", () => {
  for (const dark of [false, true]) {
    const ink = miniPlayerInk(dark);
    for (const [role, color] of [["foreground", ink.foreground], ["secondary", ink.secondary]] as const) {
      assert.ok(inkContrastOnPlate(color, dark) >= READABLE_TEXT, `${dark ? "dark" : "light"} ${role} ${color} reads ${inkContrastOnPlate(color, dark).toFixed(2)}:1`);
    }
  }
});

test("every button the mini player draws on Android has pinned Material artwork", () => {
  const manifest = JSON.parse(readFileSync(new URL("../../../assets/material-symbols.json", import.meta.url), "utf8"));
  const glyphs = ["play.fill", "pause.fill", "backward.fill", "forward.fill", "xmark", ...[10, 15, 30].flatMap((seconds) => [`gobackward.${seconds}`, `goforward.${seconds}`])];
  for (const glyph of glyphs) {
    const symbol = materialMiniPlayerGlyph(glyph);
    assert.ok(symbol && manifest.icons[manifest.javascript[symbol]]?.paths.length, glyph);
  }
  assert.notEqual(materialMiniPlayerGlyph("gobackward.15"), materialMiniPlayerGlyph("goforward.15"));
  assert.equal(materialMiniPlayerGlyph("pip.enter"), null);
});
