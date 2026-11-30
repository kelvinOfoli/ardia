import { DISCORD, MIN_MACOS, REPO } from "./release";

export const SITE = "ardia.dev";
export const FIRST_RELEASE = "September 25, 2026";
export const MAKER = "Mantra Patel";

export const SHORT =
  "Ardia is a free, open-source Chromium browser with Arc’s sidebar, Dia’s look, built-in uBlock Origin, and a CLI for your own agents.";
export const LONG = `Ardia is a free, open-source web browser combining Arc’s sidebar and workflow with Dia’s clean look, built on real Chromium so sites, Chrome Web Store extensions and DevTools run natively. Full uBlock Origin is built in (including cookie banners), Google’s background services are stripped out, and there is no built-in AI — instead, the official ardia CLI lets your own Claude Code or Codex agents drive the browser locally. One-click Arc import brings over spaces, pinned tabs, nested folders, splits, themes, passwords, cookies and Air Traffic Control rules. Profiles keep work and home apart, and end-to-end encrypted Sync runs through your own iCloud Drive or chosen folder. Ardia is open source under GPL-3.0, notarized by Apple on macOS (${MIN_MACOS}+, Apple Silicon), and available for Windows (x64 & Arm64), Linux (x86-64), iPhone (TestFlight) and Android (APK). The first public build shipped on ${FIRST_RELEASE}.`;

export const FACTS: { term: string; value: string; href?: string }[] = [
  { term: "Name", value: "Ardia" },
  { term: "What", value: "A free, open-source Chromium browser with Arc’s sidebar and Dia’s look" },
  { term: "Engine", value: "Chromium, with Helium’s privacy patches and built-in uBlock Origin" },
  { term: "Platforms", value: `macOS (${MIN_MACOS}+, Apple Silicon), Windows 10/11 (x64 & Arm64), Linux (x86-64), iOS (TestFlight), Android (APK)` },
  { term: "AI & Agents", value: "No built-in AI; official ardia CLI (ardia browse & ardia computer) for your own Claude Code or Codex" },
  { term: "Sync", value: "End-to-end encrypted through your own iCloud Drive or local folder" },
  { term: "Price", value: "Free" },
  { term: "License", value: "GPL-3.0 (Ardia’s own code: Apache-2.0)" },
  { term: "First release", value: FIRST_RELEASE },
  { term: "Made by", value: MAKER },
  { term: "Website", value: SITE, href: `https://${SITE}` },
  { term: "Source", value: REPO.replace("https://", ""), href: REPO },
  { term: "Community", value: "Discord", href: DISCORD },
];

export const COLOURS: { name: string; hex: string; use: string }[] = [
  { name: "Sun", hex: "#E6BC62", use: "The logo’s sun." },
  { name: "Sage", hex: "#71955A", use: "The hill at the back." },
  { name: "Forest", hex: "#203F32", use: "The hill in front." },
  { name: "Parchment", hex: "#F9F5E3", use: "The app icon’s tile." },
  { name: "Paper", hex: "#F1ECE2", use: "The site’s background." },
  { name: "Ink", hex: "#16130F", use: "Text on the site." },
];

export const FONTS = [
  {
    name: "Allo",
    by: "Josh Puckett",
    use: "Headlines and body text, optical-sized and friendly.",
    href: "https://allo.joshpuckett.me",
    family: "var(--poster)",
  },
  {
    name: "Martian Mono",
    by: "Evil Martians",
    use: "Inline commands and code snippets.",
    href: "https://github.com/evilmartians/mono",
    family: "var(--mono)",
  },
];

export type Format = "svg" | "png";
export interface Logo {
  id: string;
  title: string;
  use: string;
  ground: "light" | "night";
  formats: Format[];
}

export const LOGOS: Logo[] = [
  { id: "app-icon", title: "App icon", use: "The one to use. The painted tile, as it sits in the Dock.", ground: "light", formats: ["png"] },
  { id: "mark-painted", title: "Painted mark", use: "The hills without the tile, for when the logo stands on its own.", ground: "light", formats: ["png"] },
  { id: "mark-colour", title: "Flat mark", use: "Three flat colors, for small sizes and print.", ground: "light", formats: ["svg", "png"] },
  { id: "mark-black", title: "One color, black", use: "On light backgrounds.", ground: "light", formats: ["svg", "png"] },
  { id: "mark-white", title: "One color, white", use: "On dark backgrounds and photos.", ground: "night", formats: ["svg", "png"] },
];

export const SHOTS: { id: string; title: string }[] = [
  { id: "window", title: "The window" },
  { id: "split", title: "Split view" },
  { id: "tab-group", title: "Tab groups" },
  { id: "pip", title: "The mini player" },
  { id: "address-sidebar", title: "Address bar in the sidebar" },
  { id: "little-ardia", title: "Little Ardia" },
  { id: "extensions", title: "Chrome Web Store" },
  { id: "privacy", title: "Privacy settings" },
];

export const colour = (name: string) => COLOURS.find((c) => c.name === name)!.hex;

export const logoFile = (id: string, format: Format) => `ardia-${id}.${format}`;
export const shotFile = (id: string) => `ardia-screenshot-${id}.jpg`;
export const ZIP_NAME = "ardia-press-kit.zip";

export const megabytes = (bytes: number) => `${Math.max(1, Math.round(bytes / 1e6))} MB`;
