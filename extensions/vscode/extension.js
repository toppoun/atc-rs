// @ts-check
"use strict";

const vscode = require("vscode");
const receiver = require("./lib/receiver");

/** @param {vscode.ExtensionContext} context */
function activate(context) {
  // atc has a debugger on macOS and Windows.
  if (!["darwin", "win32"].includes(process.platform)) return;
  const output = vscode.window.createOutputChannel("atc Debugger", { log: true });
  context.subscriptions.push(output);
  context.subscriptions.push(
    receiver.activate(vscode, {
      version: context.extension.packageJSON.version,
      log: (line) => output.info(line),
      error: (line) => output.error(line),
    }),
  );
}

module.exports = { activate };
