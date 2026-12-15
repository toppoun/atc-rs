"use strict";

// Plays atc for the tests of this extension, on every system: a copy of Node.js named `atc` runs
// with this file preloaded (`NODE_OPTIONS`, see `editor.js`), and this answers before Node.js
// looks for the script that it took "debugger" for. It records each call in `<ATC_FAKE>/calls`.
//
// - `debugger state` makes the state directory as atc does on Windows and names it, or answers
//   with `<ATC_FAKE>/state-answer` if that file exists.
// - Everything else answers with `<ATC_FAKE>/answer`.

const fs = require("node:fs");
const path = require("node:path");

const root = process.env.ATC_FAKE;
const args = [path.basename(process.argv[1] ?? ""), ...process.argv.slice(2)];

if (root && args[0] === "debugger") {
  fs.appendFileSync(path.join(root, "calls"), `${args.join(" ")}\n`);
  let answer;
  if (args[1] === "state") {
    const directory = path.join(root, "state", "atc", "debugger");
    for (const name of ["editors", "requests", "sessions", "partial"]) {
      fs.mkdirSync(path.join(directory, name), { recursive: true });
    }
    const given = path.join(root, "state-answer");
    answer = fs.existsSync(given)
      ? fs.readFileSync(given, "utf8")
      : JSON.stringify({ protocol: 2, status: "ready", directory });
  } else {
    answer = fs.readFileSync(path.join(root, "answer"), "utf8");
  }
  // Written at once: the process ends right after it.
  fs.writeSync(1, `${answer}\n`);
  process.exit(0);
}
