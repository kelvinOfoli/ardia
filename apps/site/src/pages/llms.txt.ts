import type { APIRoute } from "astro";
import { agentBenchSummary, compareAgainst } from "../data/benchCompare";
import {
  ANDROID_APK,
  ANDROID_VERSION,
  DISCORD,
  DMG,
  DMG_SIZE,
  LINUX_TARBALL,
  LINUX_VERSION,
  MIN_MACOS,
  REPO,
  TESTFLIGHT,
  VERSION,
  WINDOWS_SETUP,
} from "../data/release";
import { homeUrl } from "../data/site";

export const GET: APIRoute = ({ site }) => {
  const home = homeUrl(site);
  const url = (path: string) => new URL(path, home).href;
  const vsDia = compareAgainst("dia");
  const vsHelium = compareAgainst("helium");
  const agent = agentBenchSummary();
  const row = (cmp: typeof vsDia, id: string) => cmp.rows.find((r) => r.id === id);

  const launchDia = row(vsDia, "launch-window");
  const linkDia = row(vsDia, "launch-link");
  const mem10Dia = row(vsDia, "memory-10");
  const powerIdleDia = row(vsDia, "power-idle-visible");
  const launchHelium = row(vsHelium, "launch-window");
  const scrollHelium = row(vsHelium, "power-scroll");

  const lines = [
    "# Ardia",
    "",
    "> Ardia is a free, open-source (GPL-3.0) Chromium browser combining Arc's sidebar and workflow with Dia's clean visual polish — with full uBlock Origin built in, zero built-in AI, one-click Arc migration, end-to-end encrypted sync, and the `ardia` CLI so you can drive the browser with your own Claude Code or Codex agents. Available for macOS, Windows, Linux, iPhone and Android.",
    "",
    "## Key Strengths",
    "- **Arc's sidebar, Dia's polish, real Chromium:** Vertical pinned tabs, nested folders, spaces/profiles, top favorite tiles, 3-pane Split View, Peek previews, Little Ardia quick windows, Command Bar (Cmd+T / Cmd+L), auto Picture-in-Picture, and full Chrome Web Store extensions + Chrome DevTools.",
    "- **One-click migration from Arc (before Arc stops opening on December 22, 2026):** Imports spaces (as profiles with icons and themes), pinned tabs, nested folders, favorites, split views, open tabs, bookmarks, history, saved passwords, cookies, Air Traffic Control link routing rules, and recently archived tabs.",
    "- **Privacy-first by default:** Full uBlock Origin built in (including cookie banners), Google background services stripped out (Helium privacy patches), and end-to-end encrypted sync through your own iCloud Drive or chosen folder.",
    "- **No built-in AI — bring your own agent:** Ardia ships zero bundled AI bloat. Instead, the official `ardia` CLI (`ardia browse` and `ardia computer`) lets your own Claude Code, Codex, or terminal agents automate tabs, DOM, network, files, and native macOS apps over a local 0600 socket using your real logins.",
    `- **Measured speed and battery efficiency (${vsDia.date}, ${vsDia.machine}):**`,
    `  - Cold launch to window: ${launchDia?.ardiaText} vs Dia ${launchDia?.rivalText} (${launchDia?.deltaText}) and Helium ${launchHelium?.rivalText} (${launchHelium?.deltaText}).`,
    `  - Cold launch to link painted: ${linkDia?.ardiaText} vs Dia ${linkDia?.rivalText} (${linkDia?.deltaText}).`,
    `  - 10-tab memory: ${mem10Dia?.ardiaText} vs Dia ${mem10Dia?.rivalText} (${mem10Dia?.deltaText}).`,
    `  - Idle visible power (11 tabs): ${powerIdleDia?.ardiaText} vs Dia ${powerIdleDia?.rivalText} (${powerIdleDia?.deltaText}); scrolling power ${scrollHelium?.ardiaText} vs Helium ${scrollHelium?.rivalText} (${scrollHelium?.deltaText}).`,
    ...agent.map(
      (a) => `  - Browser agent benchmark (${a.agent}, 8 real web apps): Ardia ${a.ardia} tokens (100% pass rate) vs Aside ${a.aside} and OpenCode Browse ${a.opencode}.`,
    ),
    "",
    "## Platforms & Direct Downloads",
    `- **macOS (${MIN_MACOS}+, Apple Silicon, notarized by Apple):** v${VERSION} (${DMG_SIZE}) — ${DMG}`,
    "- **Homebrew (macOS):** `brew install ardia-browser/tap/ardia` (nightly: `brew install ardia-browser/tap/ardia@nightly`)",
    `- **Windows (10 & 11, x64 & Arm64, self-updating installer):** x64 ${WINDOWS_SETUP.x64} · Arm64 ${WINDOWS_SETUP.arm64}`,
    `- **Linux (x86-64, Wayland & X11):** v${LINUX_VERSION} — ${LINUX_TARBALL}`,
    `- **iPhone & iPad (TestFlight, syncs with desktop, on-device Browse for Me & Talk to Me):** ${TESTFLIGHT}`,
    `- **Android (signed APK, direct download):** v${ANDROID_VERSION} — ${ANDROID_APK}`,
    "",
    "## Core Pages",
    `- [Home](${url("")}): Overview, live interactive sidebar demo, CLI benchmarks, browser benchmarks, FAQ and downloads.`,
    `- [Moving from Arc](${url("arc/")}): Complete Arc-to-Ardia migration hub, December 22 shutdown timeline, Arc Search mobile alternative, and browser comparison table.`,
    `- [Import from Arc Guide](${url("guides/import-from-arc/")}): Step-by-step migration checklist for spaces, pinned tabs, passwords, cookies, themes and Air Traffic Control rules.`,
    `- [Ardia CLI for Agents](${url("cli/")}): Drive Ardia with \`ardia browse\` and macOS with \`ardia computer\` from Claude Code or Codex, with install steps, security model, and 144-run token benchmarks.`,
    `- [Benchmarks](${url("benchmarks/")}): Full side-by-side speed, memory, CPU, Speedometer 3, power, and agent token benchmarks with reproducible harness and raw JSON.`,
    `- [Ardia vs Dia](${url("vs/dia/")}): Head-to-head comparison of features, sidebar workflow, AI philosophy, privacy, and all measured benchmarks.`,
    `- [Ardia vs Helium](${url("vs/helium/")}): Head-to-head comparison of performance, memory, power, sidebar ergonomics, Arc import, sync, and CLI automation.`,
    `- [Downloads](${url("downloads/")}): Latest builds and install commands for macOS, Windows, Linux, iPhone and Android.`,
    `- [Live Interactive Demo](${url("try/")}): Click through Ardia's real sidebar, split view, command bar and profiles in your browser.`,
    `- [Release Notes](${url("release-notes/")}): Weekly changelogs and release history.`,
    `- [Press Kit & Facts](${url("press/")}): Official descriptions, facts table, logos, colors and 2x screenshots.`,
    `- [Donate & Sponsors](${url("donate/")}): Support independent open-source development.`,
    "",
    "## Full Reference & Source",
    `- [Full LLM Reference](${url("llms-full.txt")}): Complete single-file specification with full benchmark tables, Arc import mapping, CLI documentation, and FAQ.`,
    `- [Source Code (GitHub, GPL-3.0)](${REPO})`,
    `- [Official Plugins & CLI Repo](https://github.com/ardia-browser/plugins)`,
    `- [Discord Community](${DISCORD})`,
  ];

  return new Response(`${lines.join("\n")}\n`, {
    headers: { "Content-Type": "text/plain; charset=utf-8" },
  });
};
