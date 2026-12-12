// DBG0-M (macOS): read the isolated VS Code window through the Chrome DevTools Protocol.
// Usage: node m_cdp.js <port> <out.png|-> [expression] [--header <pane title>]... [--click <row prefix>]...
// --header clicks a pane header (collapses it); --click clicks a Variables row (expands it).
// Only the instance started by m_vscode.py with --remote-debugging-port listens on <port>
// (127.0.0.1). The screenshot shows that window's content only, never the rest of the screen.
// With an expression, prints the JSON value of Runtime.evaluate in the workbench page.
const fs = require("fs");

async function main() {
  const argv = process.argv.slice(2);
  const clicks = [];
  for (let i = argv.findIndex((a) => a === "--click" || a === "--header"); i >= 0; i = argv.findIndex((a) => a === "--click" || a === "--header")) {
    const [kind, text] = argv.splice(i, 2);
    clicks.push([kind === "--header" ? ".pane-header" : ".debug-variables .monaco-list-row", text]);
  }
  const [port, out, expr] = argv;
  const list = await (await fetch(`http://127.0.0.1:${port}/json/list`)).json();
  const page = list.find((t) => t.type === "page" && /workbench/.test(t.url));
  if (!page) throw new Error("workbench page not found");
  const ws = new WebSocket(page.webSocketDebuggerUrl);
  await new Promise((r, j) => { ws.onopen = r; ws.onerror = j; });
  let id = 0;
  const pending = new Map();
  ws.onmessage = (m) => {
    const msg = JSON.parse(m.data);
    if (msg.id && pending.has(msg.id)) { pending.get(msg.id)(msg); pending.delete(msg.id); }
  };
  const call = (method, params = {}) => new Promise((r) => { id += 1; pending.set(id, r); ws.send(JSON.stringify({ id, method, params })); });
  for (const [selector, prefix] of clicks) {
    const find = `(() => { const r = [...document.querySelectorAll(${JSON.stringify(selector)})].find(e => e.textContent.trim().startsWith(${JSON.stringify(prefix)}));
      if (!r) return null; const b = r.getBoundingClientRect(); return {x: b.left + b.width / 2, y: b.top + b.height / 2}; })()`;
    const pos = (await call("Runtime.evaluate", { expression: find, returnByValue: true })).result.result.value;
    if (!pos) { console.error("row not found: " + prefix); continue; }
    for (const type of ["mousePressed", "mouseReleased"]) await call("Input.dispatchMouseEvent", { type, x: pos.x, y: pos.y, button: "left", clickCount: 1 });
    await new Promise((r) => setTimeout(r, 1200));
  }
  if (out && out !== "-") {
    const shot = await call("Page.captureScreenshot", { format: "png" });
    fs.writeFileSync(out, Buffer.from(shot.result.data, "base64"));
  }
  if (expr) {
    const r = await call("Runtime.evaluate", { expression: expr, returnByValue: true });
    console.log(JSON.stringify(r.result.result.value));
  }
  ws.close();
}
main().catch((e) => { console.error(String(e)); process.exit(1); });
