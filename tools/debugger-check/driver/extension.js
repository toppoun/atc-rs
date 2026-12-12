"use strict";

// Carries out the steps of vscode.py in the isolated window: it reads <directory>/<n>.json and
// answers with <n>.answer.json. It uses VS Code's own commands, as a user's key presses do.

const fs = require("node:fs");
const path = require("node:path");
const vscode = require("vscode");

const directory = process.env.ATC_CHECK_DRIVER;
const stops = [];

const steps = {
  ping: () => vscode.version,
  open: async ({ file }) => {
    await vscode.window.showTextDocument(vscode.Uri.file(file));
  },
  edit: async ({ text }) => {
    await vscode.window.activeTextEditor.edit((edit) => edit.insert(new vscode.Position(0, 0), text));
  },
  breakpoint: ({ file, line }) => {
    const location = new vscode.Location(vscode.Uri.file(file), new vscode.Position(line - 1, 0));
    vscode.debug.addBreakpoints([new vscode.SourceBreakpoint(location)]);
  },
  clear: () => vscode.debug.removeBreakpoints(vscode.debug.breakpoints),
  command: ({ name }) => void vscode.commands.executeCommand(name),
  start: ({ configuration }) => vscode.debug.startDebugging(undefined, configuration),
  request: ({ command, body }) => vscode.debug.activeDebugSession.customRequest(command, body),
  state: () => ({
    stops,
    session: vscode.debug.activeDebugSession?.type ?? null,
    terminals: vscode.window.terminals.length,
    file: vscode.window.activeTextEditor?.document.uri.fsPath ?? null,
    line: vscode.window.activeTextEditor ? vscode.window.activeTextEditor.selection.active.line + 1 : null,
  }),
};

function activate(context) {
  if (!directory) return;
  context.subscriptions.push(
    vscode.debug.registerDebugAdapterTrackerFactory("*", {
      createDebugAdapterTracker: () => ({
        onDidSendMessage: (message) => {
          if (message.type === "event" && message.event === "stopped") stops.push(message.body.threadId);
        },
      }),
    }),
  );
  let next = 1;
  let busy = false;
  const timer = setInterval(async () => {
    const file = path.join(directory, `${next}.json`);
    if (busy || !fs.existsSync(file)) return;
    busy = true;
    const step = JSON.parse(fs.readFileSync(file, "utf8"));
    let answer;
    try {
      answer = { value: (await steps[step.step](step)) ?? null };
    } catch (error) {
      answer = { error: String(error) };
    }
    const temporary = path.join(directory, "answer.tmp");
    fs.writeFileSync(temporary, JSON.stringify(answer));
    fs.renameSync(temporary, path.join(directory, `${next}.answer.json`));
    next += 1;
    busy = false;
  }, 50);
  context.subscriptions.push({ dispose: () => clearInterval(timer) });
}

module.exports = { activate };
