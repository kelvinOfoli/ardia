import { useEffect, useState } from "react";
import { createRoot } from "react-dom/client";
import { LiquidGlassLayer } from "../src/shims/web/liquidGlass";
import { MenuHost, showMenu } from "../src/shims/web/menus";
import "../src/styles.css";

const ROWS = ["First row", "Second row", "Third row", "Fourth row"].map((title, i) => ({ id: `row-${i}`, title }));

document.body.style.cssText = "margin:0;width:100vw;height:100vh;background:linear-gradient(90deg,#d04848,#4868d0);font:14px system-ui";
const sheet = document.createElement("style");
sheet.textContent = [
  "#fade{position:absolute;left:420px;top:320px;width:120px;height:40px;border:0;background:#eee;transition:background-color 120ms}",
  "#fade:hover{background:#333}",
  "#open-panel{position:absolute;left:420px;top:20px;width:120px;height:32px}",
  "#panel{position:absolute;left:24px;top:70px;width:300px;height:140px;border-radius:12px;background:#202024;color:#fff;padding:8px 14px;box-sizing:border-box;line-height:26px}",
].join("\n");
document.head.appendChild(sheet);

function Page() {
  const [panel, setPanel] = useState(false);
  useEffect(() => {
    const close = (e: KeyboardEvent) => e.key === "Escape" && setPanel(false);
    document.addEventListener("keydown", close);
    return () => document.removeEventListener("keydown", close);
  }, []);
  return (
    <div id="window" style={{ position: "fixed", inset: 0 }}>
      <div
        id="stage"
        style={{ position: "absolute", inset: 0 }}
        onContextMenu={(e) => {
          e.preventDefault();
          void showMenu(ROWS);
        }}
      />
      <div id="field" style={{ position: "absolute", left: 40, top: 80, width: 240, height: 36, borderRadius: 10, pointerEvents: "none" }}>
        <LiquidGlassLayer theme="light" glassStyle="clear" cornerRadius={10} radius={10} enabled fallback={null} />
      </div>
      <button id="fade">Fade</button>
      <button id="open-panel" onClick={() => setPanel(true)}>Open panel</button>
      {panel ? (
        <div id="panel">
          {ROWS.map((row) => (
            <div key={row.id}>{row.title}</div>
          ))}
        </div>
      ) : null}
      <MenuHost />
    </div>
  );
}

createRoot(document.getElementById("root")!).render(<Page />);
