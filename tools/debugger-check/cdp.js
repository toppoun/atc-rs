"use strict";

// Looks at the isolated window of vscode.py through its debugging port on 127.0.0.1.
// Usage: node cdp.js <port> <image|-> <expression|-> [--click <selector> <text prefix>]...
// Only the content of that window is captured.

const fs = require("node:fs");

async function main() {
  const [port, image, expression, ...rest] = process.argv.slice(2);
  const pages = await (await fetch(`http://127.0.0.1:${port}/json/list`)).json();
  const page = pages.find((candidate) => candidate.type === "page" && /workbench/.test(candidate.url));
  if (!page) throw new Error("the workbench was not found");
  const socket = new WebSocket(page.webSocketDebuggerUrl);
  await new Promise((resolve, reject) => Object.assign(socket, { onopen: resolve, onerror: reject }));
  const waiting = new Map();
  socket.onmessage = ({ data }) => {
    const message = JSON.parse(data);
    waiting.get(message.id)?.(message);
  };
  let id = 0;
  const call = (method, params = {}) =>
    new Promise((resolve) => {
      id += 1;
      waiting.set(id, resolve);
      socket.send(JSON.stringify({ id, method, params }));
    });
  const evaluate = async (code) =>
    (await call("Runtime.evaluate", { expression: code, returnByValue: true, awaitPromise: true })).result.result.value;

  for (let index = 0; index < rest.length; index += 3) {
    const [selector, prefix] = rest.slice(index + 1, index + 3);
    const place = await evaluate(`(() => {
      const found = [...document.querySelectorAll(${JSON.stringify(selector)})]
        .find((element) => element.textContent.trim().startsWith(${JSON.stringify(prefix)}));
      if (!found) return null;
      const box = found.getBoundingClientRect();
      return { x: box.left + Math.min(box.width / 2, 60), y: box.top + box.height / 2 };
    })()`);
    if (!place) throw new Error(`nothing to click: ${prefix}`);
    for (const type of ["mousePressed", "mouseReleased"]) {
      await call("Input.dispatchMouseEvent", { type, ...place, button: "left", clickCount: 1 });
    }
    await new Promise((resolve) => setTimeout(resolve, 800));
  }
  if (image !== "-") {
    const capture = await call("Page.captureScreenshot", { format: "png" });
    fs.writeFileSync(image, Buffer.from(capture.result.data, "base64"));
  }
  if (expression !== "-") console.log(JSON.stringify(await evaluate(expression)));
  socket.close();
}

main().catch((error) => {
  console.error(String(error));
  process.exit(1);
});
