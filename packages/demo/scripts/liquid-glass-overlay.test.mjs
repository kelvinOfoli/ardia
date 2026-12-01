import assert from "node:assert/strict";
import { before, after, test } from "node:test";
import { fileURLToPath } from "node:url";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createServer } from "vite";
import { CHROMIUM_MISSING, launchChromium } from "../../../scripts/lib/test-chromium.mjs";

const CHANGED_CHANNEL_SUM = 30;
const IDLE_POINTER = { x: 600, y: 380 };

let server;
let browser;
let cacheDir;

before(async () => {
  if (CHROMIUM_MISSING) return;
  cacheDir = await mkdtemp(join(tmpdir(), "ardia-liquid-glass-overlay-"));
  server = await createServer({
    cacheDir,
    root: fileURLToPath(new URL("../", import.meta.url)),
    configFile: fileURLToPath(new URL("../vite.config.ts", import.meta.url)),
    server: { host: "127.0.0.1", port: 0 },
  });
  await server.listen();
  browser = await launchChromium({ args: ["--enable-unsafe-swiftshader"] });
});

after(async () => {
  await browser?.close();
  await server?.close();
  if (cacheDir) await rm(cacheDir, { recursive: true, force: true });
});

async function openGlassPage() {
  const page = await browser.newPage({ viewport: { width: 640, height: 400 }, deviceScaleFactor: 1 });
  await page.goto(`${server.resolvedUrls.local[0]}tests/liquid-glass-overlay.html`);
  await page.waitForSelector("[data-ardia-liquid-glass='ready']");
  const field = await page.locator("#field").boundingBox();
  const fieldShot = () => page.screenshot({ clip: field });
  const changedPixels = (earlier, later) =>
    page.evaluate(async ([a, b, limit]) => {
      const pixels = async (png) => {
        const image = await createImageBitmap(await (await fetch(`data:image/png;base64,${png}`)).blob());
        const context = new OffscreenCanvas(image.width, image.height).getContext("2d");
        context.drawImage(image, 0, 0);
        return context.getImageData(0, 0, image.width, image.height).data;
      };
      const [x, y] = [await pixels(a), await pixels(b)];
      let changed = 0;
      for (let i = 0; i < x.length; i += 4) if (Math.abs(x[i] - y[i]) + Math.abs(x[i + 1] - y[i + 1]) + Math.abs(x[i + 2] - y[i + 2]) > limit) changed++;
      return changed;
    }, [earlier.toString("base64"), later.toString("base64"), CHANGED_CHANNEL_SUM]);
  const covers = (box) => !!box && box.y < field.y + field.height && box.y + box.height > field.y && box.x < field.x + field.width && box.x + box.width > field.x;
  const retakeWhileOpenThenClose = async () => {
    const fade = await page.locator("#fade").boundingBox();
    await page.evaluate(() => {
      window.faded = new Promise((done) => document.getElementById("fade").addEventListener("transitionend", () => done(), { once: true }));
    });
    await page.mouse.move(fade.x + fade.width / 2, fade.y + fade.height / 2, { steps: 6 });
    await page.evaluate(() => window.faded);
    await page.evaluate(() => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done))));
    await page.keyboard.press("Escape");
    await page.waitForTimeout(400);
  };
  await page.mouse.move(IDLE_POINTER.x, IDLE_POINTER.y);
  await page.waitForTimeout(300);
  return { page, field, fieldShot, changedPixels, covers, retakeWhileOpenThenClose };
}

test("a menu opened over liquid glass leaves no ghost of itself in the glass once it closes", { skip: CHROMIUM_MISSING, timeout: 60_000 }, async (t) => {
  const { page, field, fieldShot, changedPixels, covers, retakeWhileOpenThenClose } = await openGlassPage();
  t.after(() => page.close());
  const before = await fieldShot();
  await page.mouse.click(60, 60, { button: "right" });
  assert.ok(covers(await page.locator(".ardia-menu").boundingBox()), "the menu opens over the glass");
  await retakeWhileOpenThenClose();
  assert.equal(await page.locator(".ardia-menu").count(), 0, "the menu closed");
  const changed = await changedPixels(before, await fieldShot());
  t.diagnostic(`field pixels changed by the closed menu: ${changed} of ${Math.round(field.width * field.height)}`);
  assert.equal(changed, 0, "the glass shows what it showed before the menu opened");
});

test("a panel laid over liquid glass in the page, as the command bar is, leaves no ghost once it closes", { skip: CHROMIUM_MISSING, timeout: 60_000 }, async (t) => {
  const { page, field, fieldShot, changedPixels, covers, retakeWhileOpenThenClose } = await openGlassPage();
  t.after(() => page.close());
  const before = await fieldShot();
  await page.locator("#open-panel").click();
  assert.ok(covers(await page.locator("#panel").boundingBox()), "the panel opens over the glass");
  await retakeWhileOpenThenClose();
  assert.equal(await page.locator("#panel").count(), 0, "the panel closed");
  const changed = await changedPixels(before, await fieldShot());
  t.diagnostic(`field pixels changed by the closed panel: ${changed} of ${Math.round(field.width * field.height)}`);
  assert.equal(changed, 0, "the glass shows what it showed before the panel opened");
});
