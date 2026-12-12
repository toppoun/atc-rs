// @ts-check
"use strict";

const vscode = require("vscode");
const { Receiver } = require("./lib/receiver");

/** @param {vscode.ExtensionContext} context */
function activate(context) {
  // atc has a debugger only on macOS so far.
  if (process.platform !== "darwin") return;
  const output = vscode.window.createOutputChannel("atc Debugger", { log: true });
  context.subscriptions.push(output);
  try {
    const receiver = new Receiver(vscode, {
      version: context.extension.packageJSON.version,
      log: (line) => output.info(line),
    });
    context.subscriptions.push(receiver);
    receiver.start();
  } catch (error) {
    output.error(`atc debug requests cannot be received: ${error}`);
  }
}

module.exports = { activate };
