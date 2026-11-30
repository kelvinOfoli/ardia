import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { existsSync, readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "../../..");

const iconFiles = execFileSync("git", ["ls-files", "*.icon/icon.json"], { cwd: root, encoding: "utf8" })
  .split("\n")
  .filter(Boolean);

const icons = iconFiles.map((file) => ({ file, dir: dirname(file), json: JSON.parse(readFileSync(join(root, file), "utf8")) }));

const layersOf = (icon) => icon.json.groups.flatMap((group) => group.layers);
const imageSpecializations = (layer) => layer["image-name-specializations"] ?? [];
const hasTintedLayers = (icon) => layersOf(icon).some((layer) => imageSpecializations(layer).some((entry) => entry.appearance === "tinted"));
const withTinted = icons.filter(hasTintedLayers);

const fillFor = (icon, appearance) => icon.json["fill-specializations"]?.find((entry) => entry.appearance === appearance);

const stops = (fill) => {
  assert.ok(fill.value["linear-gradient"], "a tinted fill is a linear gradient");
  return fill.value["linear-gradient"].map((stop) => {
    const [space, channels] = stop.split(":");
    assert.equal(space, "srgb");
    const [r, g, b] = channels.split(",").map(Number);
    return { r, g, b };
  });
};

test("the Mac and iPhone app icons carry tinted layers", () => {
  const files = withTinted.map((icon) => icon.file);
  assert.ok(files.includes("apps/browser/macos/Ardia-macOS/AppIcon.icon/icon.json"));
  assert.ok(files.includes("apps/phone/ios/App/AppIcon.icon/icon.json"));
});

test("an icon with tinted layers also has a tinted fill, next to its default and dark ones", () => {
  for (const icon of withTinted) {
    const appearances = (icon.json["fill-specializations"] ?? []).map((entry) => entry.appearance ?? "default");
    assert.deepEqual(appearances, ["default", "dark", "tinted"], `${icon.file} fill-specializations`);
  }
});

test("the tinted fill is a neutral mid grey, so the system tint colours the plate and the white hills stay readable", () => {
  for (const icon of withTinted) {
    const fill = fillFor(icon, "tinted");
    assert.ok(fill, `${icon.file} has a tinted fill`);
    for (const { r, g, b } of stops(fill)) {
      assert.ok(r === g && g === b, `${icon.file} tinted fill is neutral`);
      assert.ok(r > 0.25, `${icon.file} tinted fill is not near-black (${r})`);
      assert.ok(r < 0.75, `${icon.file} tinted fill is dark enough for the white hills (${r})`);
    }
  }
});

test("the tinted fill keeps the default fill's direction", () => {
  for (const icon of withTinted) {
    const fill = fillFor(icon, "tinted");
    assert.ok(fill, `${icon.file} has a tinted fill`);
    assert.deepEqual(fill.value.orientation, icon.json["fill-specializations"][0].value.orientation);
  }
});

test("every layer image an icon names is in its Assets folder", () => {
  for (const icon of icons) {
    for (const layer of layersOf(icon)) {
      const names = [layer["image-name"], ...imageSpecializations(layer).map((entry) => entry.value)].filter(Boolean);
      for (const name of names) assert.ok(existsSync(join(root, icon.dir, "Assets", name)), `${icon.dir}/Assets/${name}`);
    }
  }
});
