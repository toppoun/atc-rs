// DBG0 PoC extension (temporary, not product code).
// Verifies: inline startDebugging, a DebugAdapterDescriptorFactory that runs `gdb -i=dap`,
// a DebugAdapterTracker observing DAP traffic, customRequest access to stopped-state data,
// a file-based start request, and whether any terminal is opened.
const vscode = require("vscode");
const fs = require("fs");
const path = require("path");

const GDB = process.env.ATC_DBG0_GDB || "C:\\msys64\\ucrt64\\bin\\gdb.exe";
const log = [];
const result = { steps: [], trackerEvents: [], customRequests: {}, terminalsBefore: 0, terminalsAfter: 0 };
let resultPath = null;

function note(msg) {
  result.steps.push(`${Date.now()} ${msg}`);
}

function finish(extra) {
  Object.assign(result, extra || {});
  result.terminalsAfter = vscode.window.terminals.length;
  result.terminalNames = vscode.window.terminals.map((t) => t.name);
  fs.writeFileSync(resultPath, JSON.stringify(result, null, 1));
  setTimeout(() => vscode.commands.executeCommand("workbench.action.quit"), 500);
}

async function pagedLocals(session, frameId) {
  const scopes = await session.customRequest("scopes", { frameId });
  const locals = scopes.scopes.find((s) => s.presentationHint === "locals") || scopes.scopes[0];
  const items = [];
  for (let i = 0; i < (locals.namedVariables || 0); i++) {
    try {
      const r = await session.customRequest("variables", { variablesReference: locals.variablesReference, start: i, count: 1 });
      items.push(...r.variables.map((v) => ({ name: v.name, value: v.value, ref: v.variablesReference, indexed: v.indexedVariables })));
    } catch (e) {
      items.push({ index: i, error: String(e.message || e) });
    }
  }
  let wholeScope;
  try {
    await session.customRequest("variables", { variablesReference: locals.variablesReference });
    wholeScope = "ok";
  } catch (e) {
    wholeScope = "error: " + (e.message || e);
  }
  return { items, wholeScope };
}

async function onFirstStop(session, threadId) {
  const st = await session.customRequest("stackTrace", { threadId, startFrame: 0, levels: 5 });
  const frame = st.stackFrames[0];
  result.customRequests.frame = { name: frame.name, line: frame.line, source: frame.source && frame.source.path };
  const locals = await pagedLocals(session, frame.id);
  result.customRequests.locals = locals;
  const a = locals.items.find((v) => v.name === "a");
  if (a && a.ref) {
    const ch = await session.customRequest("variables", { variablesReference: a.ref, start: 0, count: 5 });
    result.customRequests.a = ch.variables.map((v) => [v.name, v.value]);
  }
  const dp = locals.items.find((v) => v.name === "dp");
  if (dp && dp.ref) {
    const rows = await session.customRequest("variables", { variablesReference: dp.ref });
    const row2 = await session.customRequest("variables", { variablesReference: rows.variables[2].variablesReference });
    result.customRequests.dp_rows = rows.variables.length;
    result.customRequests.dp_row2 = row2.variables.map((v) => [v.name, v.value]);
  }
  const ev = await session.customRequest("evaluate", { expression: "sum + n", frameId: frame.id, context: "watch" });
  result.customRequests.eval = ev.result;
  result.activeStackItem = vscode.debug.activeStackItem ? String(vscode.debug.activeStackItem.constructor.name) : null;
}

function activate(context) {
  const ws = vscode.workspace.workspaceFolders && vscode.workspace.workspaceFolders[0];
  if (!ws) return;
  const dir = path.join(ws.uri.fsPath, ".atc-dbg0");
  resultPath = path.join(dir, "result.json");
  result.terminalsBefore = vscode.window.terminals.length;
  note("activated");

  context.subscriptions.push(
    vscode.debug.registerDebugAdapterDescriptorFactory("atc-gdb", {
      createDebugAdapterDescriptor(session) {
        note("descriptor for " + session.configuration.atcSessionId);
        return new vscode.DebugAdapterExecutable(GDB, ["-q", "-i=dap"], { cwd: session.configuration.cwd });
      },
    })
  );

  let stops = 0;
  result.sessionIds = [];
  context.subscriptions.push(vscode.debug.onDidStartDebugSession((s) => {
    result.sessionIds.push(s.id);
    note("started vscode-session " + s.id + " atc " + s.configuration.atcSessionId);
  }));
  context.subscriptions.push(
    vscode.debug.registerDebugAdapterTrackerFactory("*", {
      createDebugAdapterTracker(session) {
        return {
          onWillReceiveMessage(m) {
            if (m.type === "request") result.trackerEvents.push(["->", m.command]);
          },
          onDidSendMessage(m) {
            if (m.type === "event" && m.event !== "module" && m.event !== "thread") {
              result.trackerEvents.push(["<-", m.event, m.event === "output" ? m.body.output.slice(0, 80) : m.body && m.body.reason]);
            }
            if (m.type === "event" && m.event === "stopped") {
              stops += 1;
              const n = stops;
              setTimeout(async () => {
                try {
                  if (result.mode === "restart" && n === 1) {
                    result.sessionsBeforeRestart = result.sessionIds.length;
                    note("restart via UI command");
                    await vscode.commands.executeCommand("workbench.action.debug.restart");
                    return;
                  }
                  if (result.mode === "restart" && n === 2) {
                    await onFirstStop(session, m.body.threadId);
                    note("second session inspected; removing breakpoints and continuing");
                    vscode.debug.removeBreakpoints(vscode.debug.breakpoints);
                    await vscode.commands.executeCommand("workbench.action.debug.continue");
                    return;
                  }
                  if (n === 1) {
                    await onFirstStop(session, m.body.threadId);
                    note("first stop inspected; stepping over via UI command");
                    await vscode.commands.executeCommand("workbench.action.debug.stepOver");
                  } else if (n === 2) {
                    const st = await session.customRequest("stackTrace", { threadId: m.body.threadId, levels: 1 });
                    result.customRequests.afterStepOverLine = st.stackFrames[0].line;
                    note("removing breakpoints and continuing via UI command");
                    vscode.debug.removeBreakpoints(vscode.debug.breakpoints);
                    await vscode.commands.executeCommand("workbench.action.debug.continue");
                  }
                } catch (e) {
                  note("error in stop handler: " + (e.stack || e));
                }
              }, 300);
            }
          },
          onExit(code, signal) {
            result.adapterExit = [code, signal];
          },
          onError(e) {
            note("tracker error " + e);
          },
        };
      },
    })
  );

  context.subscriptions.push(
    vscode.debug.onDidTerminateDebugSession((s) => {
      note("terminated " + s.configuration.atcSessionId + " vscode-session " + s.id);
      if (result.mode === "restart" && stops < 2) return;
      setTimeout(() => finish(), 1000);
    })
  );

  const start = async () => {
    const reqPath = path.join(dir, "request.json");
    if (!fs.existsSync(reqPath) || result.started) return;
    result.started = true;
    const req = JSON.parse(fs.readFileSync(reqPath, "utf8"));
    note("request seen " + req.sessionId);
    result.mode = req.mode || "basic";
    const uri = vscode.Uri.file(req.source);
    vscode.debug.addBreakpoints([new vscode.SourceBreakpoint(new vscode.Location(uri, new vscode.Position(req.line - 1, 0)))]);
    await vscode.window.showTextDocument(uri);
    const ok = await vscode.debug.startDebugging(ws, {
      type: "atc-gdb",
      request: "launch",
      name: "atc debug " + req.sessionId,
      program: req.program,
      args: req.args,
      cwd: req.cwd,
      atcSessionId: req.sessionId,
    });
    note("startDebugging returned " + ok);
  };
  const watcher = vscode.workspace.createFileSystemWatcher(new vscode.RelativePattern(ws, ".atc-dbg0/request.json"));
  watcher.onDidCreate(start);
  watcher.onDidChange(start);
  context.subscriptions.push(watcher);
  start();
  setTimeout(() => {
    if (!fs.existsSync(resultPath)) finish({ timeout: true });
  }, 90000);
}

function deactivate() {}

module.exports = { activate, deactivate };
