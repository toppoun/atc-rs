"use strict";

// Carries out the steps of vscode.py in the isolated window: it reads <directory>/<n>.json and
// answers with <n>.answer.json. It uses VS Code's own commands, as a user's key presses do.

const fs = require("node:fs");
const path = require("node:path");
const vscode = require("vscode");

const directory = process.env.ATC_CHECK_DRIVER;
const stops = [];
// What VS Code did with debug adapters and sessions, in order, for the checks to read (`log`).
const events = [];
const terminals = [];
// Stop to press after VS Code sends a request to the next adapter (`stopAfter`).
let pendingStop = null;

function note(kind, details) {
  events.push({ at: Date.now(), kind, ...details });
}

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
  // Presses Stop `delay` milliseconds after VS Code sends the request `command` to the next adapter,
  // as a user who stops a debug session that is starting (S-R of DBG3_DESIGN.md 7.3).
  stopAfter: ({ command, delay }) => {
    pendingStop = { command, delay };
  },
  // Acts in the gap of the next Restart, once VS Code has ended the debug session of the old
  // adapter and before it starts the next one: Stop, or a file for the check to act on.
  gap: ({ action }) => {
    const listener = vscode.debug.onDidTerminateDebugSession((session) => {
      listener.dispose();
      note("gap", { id: session.id, action });
      if (action === "stop") void vscode.debug.stopDebugging(session);
      else fs.writeFileSync(path.join(directory, "gap"), "");
    });
  },
  command: ({ name }) => void vscode.commands.executeCommand(name),
  start: ({ configuration }) => vscode.debug.startDebugging(undefined, configuration),
  stopAll: () => vscode.debug.stopDebugging(),
  request: ({ command, body }) => vscode.debug.activeDebugSession.customRequest(command, body),
  log: () => events.splice(0),
  pid: () => process.pid,
  // A terminal of the window that runs a program, as a user's command in the integrated terminal.
  terminal: ({ shellPath, shellArgs, cwd }) => {
    terminals.push(vscode.window.createTerminal({ name: "atc check", shellPath, shellArgs, cwd }));
    return terminals.length - 1;
  },
  // Keys that a user presses in it.
  send: ({ index, text }) => terminals[index].sendText(text, false),
  closeTerminal: ({ index }) => terminals[index].dispose(),
  terminalPid: ({ index }) => terminals[index].processId,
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
      createDebugAdapterTracker: (session) => {
        const id = session.id;
        // The session of atc that this debug session is for, to compare with what the checks observe.
        note("tracker", { id, atcSession: session.configuration?.atcSession });
        return {
          onWillStartSession: () => note("willStart", { id }),
          onWillReceiveMessage: (message) => {
            if (message.type === "request") {
              note("request", { id, command: message.command, restart: message.arguments?.restart, seq: message.seq });
              if (pendingStop && message.command === pendingStop.command) {
                const { delay } = pendingStop;
                pendingStop = null;
                setTimeout(() => {
                  note("stopPressed", { id, delay });
                  void vscode.debug.stopDebugging(session);
                }, delay);
              }
            }
          },
          onDidSendMessage: (message) => {
            if (message.type === "event" && message.event === "stopped") stops.push(message.body.threadId);
            if (message.type === "event" && message.event !== "output") {
              note("event", { id, event: message.event, body: message.body });
            } else if (message.type === "response" && ["launch", "setBreakpoints", "terminate", "disconnect"].includes(message.command)) {
              note("response", { id, command: message.command, success: message.success, body: message.body });
            }
          },
          onWillStopSession: () => note("willStop", { id }),
          onError: (error) => note("error", { id, message: String(error) }),
          onExit: (code, signal) => note("exit", { id, code, signal }),
        };
      },
    }),
    vscode.debug.onDidStartDebugSession((session) => note("started", { id: session.id })),
    vscode.debug.onDidTerminateDebugSession((session) => note("terminated", { id: session.id })),
  );
  // An extension host that VS Code started again carries on after the steps that were answered.
  let next = 1;
  while (fs.existsSync(path.join(directory, `${next}.answer.json`))) next += 1;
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
