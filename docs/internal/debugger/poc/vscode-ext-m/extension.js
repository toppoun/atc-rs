// DBG0-M PoC extension for macOS (temporary, not product code).
// File protocol: <state>/sessions/<id>/request.json (published by the owner without replacing),
// claim (exclusive create), status/*.json (one atomically renamed file per event),
// owner.lock (flock held by the owner). Generations are armed inside LLDB by m_lldb_gen.py
// (launchCommands), which lldb-dap runs again for every restart.
// Tool locations come from this extension's environment, never from a request.
const vscode = require("vscode");
const fs = require("fs");
const path = require("path");
const cp = require("child_process");

const STATE = process.env.ATC_M_STATE;
const INSTANCE = process.env.ATC_M_INSTANCE || "i1";
const LLDB_DAP = process.env.ATC_M_LLDB_DAP;
const PY = process.env.ATC_M_PY || "/usr/bin/python3";
const HOST = process.env.ATC_M_HOST_SCRIPT;
const GEN = process.env.ATC_M_GEN_SCRIPT;
const PROTOCOL = 1;
// Node has no flock: ask a tiny helper whether someone holds the owner's exclusive lock.
const PROBE = "import fcntl,os,sys\nfd=os.open(sys.argv[1],os.O_RDONLY|os.O_NOFOLLOW)\ntry:\n fcntl.flock(fd,fcntl.LOCK_SH|fcntl.LOCK_NB)\n sys.exit(1)\nexcept BlockingIOError:\n sys.exit(0)";

const result = { instance: INSTANCE, steps: [], decisions: {}, resolveCalls: 0, factory: [], trackers: [], terminals: {}, probes: {} };
const handled = new Set();
const restarts = new Map(); // DebugSession.id -> restart requests seen by the current tracker
const restartIssued = new Set(); // DebugSession.id for which this PoC already pressed Restart
let statusSeq = 0;

function atomicWrite(file, obj) {
  const tmp = `${file}.${process.pid}.tmp`;
  fs.writeFileSync(tmp, JSON.stringify(obj, null, 1), { mode: 0o600 });
  fs.renameSync(tmp, file);
}
function note(text) {
  result.steps.push(`${Date.now()} ${text}`);
  if (STATE) {
    fs.mkdirSync(path.join(STATE, "results"), { recursive: true });
    atomicWrite(path.join(STATE, "results", `${INSTANCE}.json`), result);
  }
}
function status(sessionDir, event, body) {
  statusSeq += 1;
  const dir = path.join(sessionDir, "status");
  fs.mkdirSync(dir, { recursive: true, mode: 0o700 });
  const name = `${String(Date.now()).padStart(14, "0")}-${String(statusSeq).padStart(6, "0")}-${INSTANCE}-${event}.json`;
  atomicWrite(path.join(dir, name), { instance: INSTANCE, seq: statusSeq, event, ...body });
}
function inside(dir, file) {
  const rel = path.relative(path.resolve(dir), path.resolve(file));
  return rel !== "" && !rel.startsWith("..") && !path.isAbsolute(rel);
}
function ownerAlive(sessionDir) {
  const r = cp.spawnSync(PY, ["-I", "-c", PROBE, path.join(sessionDir, "owner.lock")], { timeout: 5000 });
  return r.status === 0;
}
function sleep(ms) {
  return new Promise((r) => setTimeout(r, ms));
}

function validate(req, sessionDir) {
  if (req.protocol !== PROTOCOL) return `unsupported protocol ${req.protocol}`;
  const folders = vscode.workspace.workspaceFolders || [];
  // APFS is case-insensitive by default but lldb matches source paths exactly: compare exactly.
  if (!folders.some((f) => path.resolve(f.uri.fsPath) === path.resolve(req.workspaceRoot))) return "workspace does not match this window";
  const st = fs.lstatSync(sessionDir);
  if (!st.isDirectory() || (st.mode & 0o077) !== 0 || st.uid !== process.getuid()) return "session directory must be ours and 0700";
  if (!ownerAlive(sessionDir)) return "stale request: owner lock is not held";
  const program = req.program;
  if (typeof program !== "string" || !inside(sessionDir, program)) return "program must be inside the session directory";
  const pst = fs.lstatSync(program, { throwIfNoEntry: false });
  if (!pst || !pst.isFile()) return "program must be a regular file (no symlink)";
  return null;
}

function launchConfig(req, sessionDir, poc) {
  return {
    type: "atc-lldb",
    request: "launch",
    name: `atc debug ${req.sessionId}`,
    program: req.program,
    cwd: req.cwd,
    // The generation handshake runs inside LLDB for the first launch and for every restart.
    launchCommands: [`command script import "${GEN}"`, `atc-gen-launch ${sessionDir}`],
    atcSessionId: req.sessionId,
    atcSessionDir: sessionDir,
    atcMode: poc.mode || "run",
    atcAdapterHost: !!poc.adapterHost,
    // PoC only: "adapter" keeps lldb-dap's own restart; "recreate" hides supportsRestartRequest so
    // that VS Code restarts by starting a new adapter (case B, by mutating a message in a tracker,
    // which the API does not promise to honour); "stop" ends the session when Restart is pressed.
    atcRestartPolicy: poc.restartPolicy || "adapter",
  };
}

async function handle(sessionDir, via) {
  if (handled.has(sessionDir)) return;
  const reqPath = path.join(sessionDir, "request.json");
  if (!fs.existsSync(reqPath)) return;
  handled.add(sessionDir);
  note(`request seen via ${via}: ${path.basename(sessionDir)}`);
  let req;
  try {
    req = JSON.parse(fs.readFileSync(reqPath, "utf8"));
  } catch (e) {
    result.decisions[path.basename(sessionDir)] = "unreadable request: " + e.message;
    return note("unreadable " + sessionDir);
  }
  const problem = validate(req, sessionDir);
  if (problem) {
    result.decisions[req.sessionId] = "rejected: " + problem;
    return note(`rejected ${req.sessionId}: ${problem}`);
  }
  try {
    const fd = fs.openSync(path.join(sessionDir, "claim"), "wx", 0o600);
    fs.writeSync(fd, INSTANCE);
    fs.closeSync(fd);
  } catch (e) {
    result.decisions[req.sessionId] = "claim lost (" + e.code + ")";
    return note(`claim lost ${req.sessionId}`);
  }
  result.decisions[req.sessionId] = "claimed";
  status(sessionDir, "claimed", {});
  const poc = req.poc || {};
  result.terminals.beforeStart = vscode.window.terminals.length;
  if (poc.breakpoint) {
    const uri = vscode.Uri.file(poc.breakpoint.source);
    vscode.debug.addBreakpoints([new vscode.SourceBreakpoint(new vscode.Location(uri, new vscode.Position(poc.breakpoint.line - 1, 0)))]);
    await vscode.window.showTextDocument(uri);
  }
  const ok = await vscode.debug.startDebugging(vscode.workspace.workspaceFolders[0], launchConfig(req, sessionDir, poc));
  status(sessionDir, "startDebugging", { ok });
}

function scan() {
  const root = path.join(STATE, "sessions");
  if (!fs.existsSync(root)) return;
  for (const name of fs.readdirSync(root)) handle(path.join(root, name), "scan");
}

async function stepsMode(session, cfg, threadId) {
  // Drive VS Code's own commands, read the state with customRequest (same connection as the UI).
  const frames = async () => (await session.customRequest("stackTrace", { threadId, startFrame: 0, levels: 1 })).stackFrames[0];
  const record = [];
  const top = await frames();
  record.push(["stop", top.name, top.line]);
  const scopes = await session.customRequest("scopes", { frameId: top.id });
  const locals = await session.customRequest("variables", { variablesReference: scopes.scopes[0].variablesReference });
  result.locals = locals.variables.map((v) => [v.name, v.value]);
  const a = locals.variables.find((v) => v.name === "a");
  if (a) result.aPartial = (await session.customRequest("variables", { variablesReference: a.variablesReference, start: 1, count: 2 })).variables.map((v) => [v.name, v.value]);
  for (const expr of ["a[i]", "dp[i][0]", "a.size()", "sum + a[i]"]) {
    try {
      const r = await session.customRequest("evaluate", { expression: expr, frameId: top.id, context: "watch" });
      record.push(["watch", expr, r.result]);
    } catch (e) {
      record.push(["watch", expr, "error: " + e.message]);
    }
  }
  for (const cmd of ["workbench.action.debug.stepInto", "workbench.action.debug.stepOver", "workbench.action.debug.stepOut", "workbench.action.debug.stepOver"]) {
    const before = stopsSeen.get(session.id) || 0;
    await vscode.commands.executeCommand(cmd);
    for (let i = 0; i < 50 && (stopsSeen.get(session.id) || 0) === before; i++) await sleep(100);
    const f = await frames();
    record.push([cmd.split(".").pop(), f.name, f.line]);
  }
  result.stepRecord = record;
  result.terminals.whileStopped = vscode.window.terminals.length;
}

const stopsSeen = new Map();

function activate(context) {
  if (!STATE) return;
  note("activated");
  context.subscriptions.push(
    vscode.debug.registerDebugConfigurationProvider("atc-lldb", {
      resolveDebugConfiguration(folder, config) {
        result.resolveCalls += 1;
        note("resolveDebugConfiguration");
        return config;
      },
    })
  );
  context.subscriptions.push(
    vscode.debug.registerDebugAdapterDescriptorFactory("atc-lldb", {
      createDebugAdapterDescriptor(session) {
        const cfg = session.configuration;
        result.factory.push({ session: session.id, at: Date.now() });
        note(`descriptor host=${cfg.atcAdapterHost}`);
        if (cfg.atcAdapterHost) {
          return new vscode.DebugAdapterExecutable(PY, ["-I", "-B", HOST, "--owner-lock", path.join(cfg.atcSessionDir, "owner.lock"), "--", LLDB_DAP], { cwd: cfg.atcSessionDir });
        }
        return new vscode.DebugAdapterExecutable(LLDB_DAP, [], { cwd: cfg.atcSessionDir });
      },
    })
  );
  context.subscriptions.push(
    vscode.debug.registerDebugAdapterTrackerFactory("atc-lldb", {
      createDebugAdapterTracker(session) {
        const cfg = session.configuration;
        result.trackers.push({ session: session.id, at: Date.now() });
        note("tracker " + session.id);
        restarts.set(session.id, 0);
        let stops = 0;
        return {
          onWillReceiveMessage(m) {
            if (m.type !== "request") return;
            if (m.command === "restart") restarts.set(session.id, restarts.get(session.id) + 1);
            if (m.command === "restart" && cfg.atcRestartPolicy === "stop") {
              note("restart requested: stopping the session instead");
              setTimeout(() => vscode.debug.stopDebugging(session), 0);
            }
            if (["launch", "restart", "disconnect", "terminate"].includes(m.command)) {
              status(cfg.atcSessionDir, "request-" + m.command, { launchSeq: restarts.get(session.id) + 1, terminateDebuggee: m.arguments && m.arguments.terminateDebuggee });
            }
          },
          onDidSendMessage(m) {
            if (m.type === "response" && m.command === "restart") status(cfg.atcSessionDir, "response-restart", { success: m.success, message: m.message });
            if (m.type === "response" && m.command === "initialize") {
              if (cfg.atcRestartPolicy === "recreate" && m.body) m.body.supportsRestartRequest = false;
              status(cfg.atcSessionDir, "initialized-adapter", { supportsRestartRequest: m.body && m.body.supportsRestartRequest });
            }
            if (m.type !== "event") return;
            const launchSeq = restarts.get(session.id) + 1;
            if (m.event === "process") status(cfg.atcSessionDir, "process", { launchSeq, pid: m.body.systemProcessId });
            if (m.event === "exited") status(cfg.atcSessionDir, "exited", { launchSeq, exitCode: m.body.exitCode });
            if (m.event === "terminated") status(cfg.atcSessionDir, "terminated", { launchSeq });
            if (m.event === "stopped") {
              stops += 1;
              stopsSeen.set(session.id, (stopsSeen.get(session.id) || 0) + 1);
              status(cfg.atcSessionDir, "stopped", { launchSeq, reason: m.body.reason, stops });
              const n = stops;
              setTimeout(async () => {
                try {
                  if (cfg.atcMode === "steps" && n === 1) {
                    await stepsMode(session, cfg, m.body.threadId);
                    note("steps done");
                    vscode.debug.removeBreakpoints(vscode.debug.breakpoints);
                    await vscode.commands.executeCommand("workbench.action.debug.continue");
                  } else if (cfg.atcMode === "hold" && n === 1) {
                    await vscode.commands.executeCommand("workbench.debug.action.focusVariablesView");
                    await vscode.commands.executeCommand("list.focusFirst");
                    await vscode.commands.executeCommand("list.expand");
                    result.terminals.whileStopped = vscode.window.terminals.length;
                    status(cfg.atcSessionDir, "variables-expanded", { launchSeq });
                  } else if (cfg.atcMode === "restart" && !restartIssued.has(session.id)) {
                    restartIssued.add(session.id);
                    await vscode.commands.executeCommand("workbench.action.debug.restart");
                  } else if (cfg.atcMode === "restart") {
                    vscode.debug.removeBreakpoints(vscode.debug.breakpoints);
                    await vscode.commands.executeCommand("workbench.action.debug.continue");
                  }
                } catch (e) {
                  note("mode error " + e.message);
                }
              }, 300);
            }
          },
          onExit(code, signal) {
            status(cfg.atcSessionDir, "adapter-exit", { code, signal });
          },
        };
      },
    })
  );
  context.subscriptions.push(
    vscode.debug.onDidStartDebugSession((s) => {
      note("onDidStartDebugSession " + s.id);
      if (s.configuration.atcMode === "cancel") vscode.debug.stopDebugging(s);
    })
  );
  context.subscriptions.push(
    vscode.debug.onDidTerminateDebugSession((s) => {
      note("onDidTerminateDebugSession " + s.id);
      result.terminals.afterEnd = vscode.window.terminals.length;
      if (s.configuration.atcSessionDir) status(s.configuration.atcSessionDir, "session-terminated", { launchSeq: restarts.get(s.id) + 1 });
    })
  );
  const watcher = vscode.workspace.createFileSystemWatcher(new vscode.RelativePattern(vscode.Uri.file(STATE), "sessions/*/request.json"));
  watcher.onDidCreate((uri) => handle(path.dirname(uri.fsPath), "watcher"));
  context.subscriptions.push(watcher);
  scan(); // requests published before activation

  const timer = setInterval(() => {
    if (fs.existsSync(path.join(STATE, `quit-${INSTANCE}`))) {
      clearInterval(timer);
      note("quit requested");
      vscode.commands.executeCommand("workbench.action.quit");
    }
    for (const s of [vscode.debug.activeDebugSession].filter(Boolean)) {
      if (fs.existsSync(path.join(s.configuration.atcSessionDir || "/nonexistent", "control-stop"))) {
        fs.unlinkSync(path.join(s.configuration.atcSessionDir, "control-stop"));
        note("control-stop: stopDebugging");
        vscode.debug.stopDebugging(s);
      }
    }
  }, 200);
}

function deactivate() {}

module.exports = { activate, deactivate };
