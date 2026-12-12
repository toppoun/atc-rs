// DBG0-W3 PoC extension for Windows and MSYS2 lldb-dap (temporary, not product code).
// The file protocol is the one of vscode-ext-w2 (request.json, claim, status/*.json, owner.lock).
// Generations are requested by lldb-dap's launch commands (w3_owner.py arm / check), which run for the
// first launch and for every Restart, without Python in LLDB. The extension only watches the result:
// a failed Restart, or a Restart without a new generation request in time, ends the session.
// Tool locations come from this extension's environment, never from a request.
const vscode = require("vscode");
const fs = require("fs");
const path = require("path");

const STATE = process.env.ATC_W3_STATE;
const INSTANCE = process.env.ATC_W3_INSTANCE || "i1";
const LLDB_DAP = process.env.ATC_W3_LLDB_DAP;
const PY = process.env.ATC_W3_PY;
const HOST = process.env.ATC_W3_HOST_SCRIPT;
const OWNER = process.env.ATC_W3_OWNER_SCRIPT;
const UCRT = process.env.ATC_W3_UCRT_BIN;
const TYPE = "atc-lldb-w3";
const PROTOCOL = 1;
const RESTART_REQUEST_MS = 5000;

const result = { instance: INSTANCE, steps: [], decisions: {}, resolveCalls: 0, factory: 0, trackers: 0, terminals: {} };
const handled = new Set();
const stopsSeen = new Map();
let statusSeq = 0;

function atomicWrite(file, obj) {
  const tmp = `${file}.${process.pid}.tmp`;
  fs.writeFileSync(tmp, JSON.stringify(obj, null, 1));
  fs.renameSync(tmp, file);
}
function note(text) {
  result.steps.push(text);
  fs.mkdirSync(path.join(STATE, "results"), { recursive: true });
  atomicWrite(path.join(STATE, "results", `${INSTANCE}.json`), result);
}
function status(dir, event, body) {
  statusSeq += 1;
  fs.mkdirSync(path.join(dir, "status"), { recursive: true });
  const name = `${String(Date.now()).padStart(14, "0")}-${String(statusSeq).padStart(5, "0")}-${INSTANCE}-${event}.json`;
  atomicWrite(path.join(dir, "status", name), { instance: INSTANCE, event, ...body });
}
const samePath = (a, b) => path.resolve(a).toLowerCase() === path.resolve(b).toLowerCase();
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
function inside(dir, file) {
  const rel = path.relative(path.resolve(dir), path.resolve(file));
  return rel !== "" && !rel.startsWith("..") && !path.isAbsolute(rel);
}
function ownerAlive(dir) {
  try {
    fs.closeSync(fs.openSync(path.join(dir, "owner.lock"), "r+"));
    return false; // nobody holds it
  } catch (e) {
    return e.code === "EBUSY" || e.code === "EPERM";
  }
}
function generations(dir) {
  return fs.readdirSync(path.join(dir, "gen")).filter((n) => n.endsWith(".request")).length;
}

function validate(req, dir) {
  if (req.protocol !== PROTOCOL) return `unsupported protocol ${req.protocol}`;
  if (!(vscode.workspace.workspaceFolders || []).some((f) => samePath(f.uri.fsPath, req.workspaceRoot))) return "workspace does not match this window";
  if (!ownerAlive(dir)) return "stale request: owner lock is not held";
  if (typeof req.program !== "string" || !inside(dir, req.program)) return "program must be inside the session directory";
  const st = fs.lstatSync(req.program, { throwIfNoEntry: false });
  if (!st || !st.isFile()) return "program must be a regular file";
  return null;
}

const quote = (s) => `"${s.replace(/\\/g, "\\\\").replace(/"/g, '\\"')}"`; // an LLDB command argument
const source = (dir, name) => `!command source -e true -s true ${quote(path.join(dir, name))}`;

async function handle(dir) {
  if (handled.has(dir) || !fs.existsSync(path.join(dir, "request.json"))) return;
  handled.add(dir);
  const req = JSON.parse(fs.readFileSync(path.join(dir, "request.json"), "utf8"));
  const problem = validate(req, dir);
  if (problem) {
    result.decisions[req.sessionId] = "rejected: " + problem;
    return note("rejected");
  }
  try {
    fs.writeFileSync(path.join(dir, "claim"), INSTANCE, { flag: "wx" });
  } catch (e) {
    result.decisions[req.sessionId] = `claim lost (${e.code})`;
    return note("claim lost");
  }
  result.decisions[req.sessionId] = "claimed";
  status(dir, "claimed", {});
  const poc = req.poc || {};
  result.terminals.before = vscode.window.terminals.length;
  if (poc.breakpoint) {
    const uri = vscode.Uri.file(poc.breakpoint.source);
    vscode.debug.addBreakpoints([new vscode.SourceBreakpoint(new vscode.Location(uri, new vscode.Position(poc.breakpoint.line - 1, 0)))]);
    await vscode.window.showTextDocument(uri);
  }
  const ok = await vscode.debug.startDebugging(vscode.workspace.workspaceFolders[0], {
    type: TYPE,
    request: "launch",
    name: `atc debug ${req.sessionId}`,
    program: req.program,
    cwd: req.cwd,
    initCommands: poc.summaries || [],
    launchCommands: [
      "platform shell -h -t 20 -- %ATC_W3_ARM%",
      source(dir, "launch.lldb"),
      "platform shell -h -t 10 -- %ATC_W3_CHECK%",
      source(dir, "checked.lldb"),
    ],
    atcSessionDir: dir,
    atcMode: poc.mode || "run",
  });
  status(dir, "startDebugging", { ok });
}

async function stepsMode(session, threadId) {
  const top = async () => (await session.customRequest("stackTrace", { threadId, startFrame: 0, levels: 1 })).stackFrames[0];
  const record = [];
  const first = await top();
  record.push(["stop", first.name, first.line]);
  const bp = vscode.debug.breakpoints[0];
  record.push(["breakpoint verified in VS Code", (await session.getDebugProtocolBreakpoint(bp)).verified]);
  const scopes = await session.customRequest("scopes", { frameId: first.id });
  const locals = (await session.customRequest("variables", { variablesReference: scopes.scopes[0].variablesReference })).variables;
  record.push(["locals", locals.map((v) => `${v.name}=${v.value}`).join(", ")]);
  const a = locals.find((v) => v.name === "a");
  record.push(["a[1..2]", (await session.customRequest("variables", { variablesReference: a.variablesReference, start: 1, count: 2 })).variables.map((v) => v.value)]);
  for (const expression of ["a[i]", "dp[i][0]", "a.size()", "sum + a[i]"]) {
    try {
      record.push(["watch " + expression, (await session.customRequest("evaluate", { expression, frameId: first.id, context: "watch" })).result]);
    } catch (e) {
      record.push(["watch " + expression, "error: " + e.message]);
    }
  }
  for (const cmd of ["stepInto", "stepOver", "stepOut", "stepOver"]) {
    const before = stopsSeen.get(session.id);
    await vscode.commands.executeCommand("workbench.action.debug." + cmd);
    for (let i = 0; i < 50 && stopsSeen.get(session.id) === before; i++) await sleep(100);
    const f = await top();
    record.push([cmd, f.name, f.line]);
  }
  result.record = record;
}

async function onStop(session, stops, body) {
  const dir = session.configuration.atcSessionDir;
  const mode = session.configuration.atcMode;
  result.terminals.whileStopped = vscode.window.terminals.length;
  const proceed = async () => {
    vscode.debug.removeBreakpoints(vscode.debug.breakpoints);
    await vscode.commands.executeCommand("workbench.action.debug.continue");
  };
  if (mode === "steps" && stops === 1) {
    await stepsMode(session, body.threadId);
    note("steps done");
    await proceed();
  } else if (mode === "hold" && stops === 1) {
    await vscode.commands.executeCommand("workbench.debug.action.focusVariablesView");
    await vscode.commands.executeCommand("list.focusFirst");
    await vscode.commands.executeCommand("list.expand");
    note("expanded");
    status(dir, "variables-expanded", {});
  } else if (mode === "restart" && stops === 1) {
    await vscode.commands.executeCommand("workbench.action.debug.restart");
  } else if (mode === "restart") {
    await proceed();
  }
}

function activate(context) {
  if (!STATE) return;
  const add = (d) => context.subscriptions.push(d);
  add(vscode.debug.registerDebugConfigurationProvider(TYPE, {
    resolveDebugConfiguration(folder, config) {
      result.resolveCalls += 1;
      return config;
    },
  }));
  add(vscode.debug.registerDebugAdapterDescriptorFactory(TYPE, {
    createDebugAdapterDescriptor(session) {
      const dir = session.configuration.atcSessionDir;
      result.factory += 1;
      const requester = (verb) => [PY, "-I", "-B", OWNER, verb, dir].map((x) => `"${x}"`).join(" ");
      const env = {
        ATC_W3_ARM: requester("arm"),
        ATC_W3_CHECK: requester("check"),
        PATH: `${UCRT};${process.env.SystemRoot}\\System32;${process.env.SystemRoot}`, // which libstdc++ the program loads
      };
      const args = ["-I", "-B", "-u", HOST, "--lock", path.join(dir, `adapter-${result.factory}.lock`), "--owner", path.join(dir, "owner.alive"), "--", LLDB_DAP];
      return new vscode.DebugAdapterExecutable(PY, args, { cwd: dir, env });
    },
  }));
  add(vscode.debug.registerDebugAdapterTrackerFactory(TYPE, {
    createDebugAdapterTracker(session) {
      const dir = session.configuration.atcSessionDir;
      result.trackers += 1;
      let stops = 0;
      const giveUp = (reason) => {
        status(dir, "restart-failed", { reason });
        vscode.debug.stopDebugging(session);
      };
      return {
        onWillReceiveMessage(m) {
          if (m.type !== "request" || !["launch", "restart", "disconnect", "terminate"].includes(m.command)) return;
          status(dir, "request-" + m.command, { terminateDebuggee: m.arguments && m.arguments.terminateDebuggee });
          if (m.command === "restart") {
            const before = generations(dir);
            setTimeout(() => generations(dir) === before && giveUp("no generation request"), RESTART_REQUEST_MS);
          }
        },
        onDidSendMessage(m) {
          if (m.type === "response" && m.command === "restart") {
            status(dir, "response-restart", { success: m.success });
            if (!m.success) giveUp("restart failed");
          }
          if (m.type !== "event") return;
          if (m.event === "capabilities") status(dir, "capabilities", { supportsRestartRequest: m.body.capabilities.supportsRestartRequest });
          if (m.event === "process") status(dir, "process", { pid: m.body.systemProcessId });
          if (m.event === "exited") status(dir, "exited", { exitCode: m.body.exitCode });
          if (m.event === "terminated") status(dir, "terminated", {});
          if (m.event === "stopped") {
            stops += 1;
            stopsSeen.set(session.id, stops);
            status(dir, "stopped", { reason: m.body.reason });
            const n = stops;
            setTimeout(() => onStop(session, n, m.body).catch((e) => note("mode error " + e.message)), 300);
          }
        },
        onExit(code, signal) {
          status(dir, "adapter-exit", { code, signal });
        },
      };
    },
  }));
  add(vscode.debug.onDidStartDebugSession((s) => {
    note("start " + s.id.slice(0, 8));
    if (s.configuration.atcMode === "cancel") vscode.debug.stopDebugging(s);
  }));
  add(vscode.debug.onDidTerminateDebugSession((s) => {
    result.terminals.after = vscode.window.terminals.length;
    note("terminate " + s.id.slice(0, 8));
    status(s.configuration.atcSessionDir, "session-terminated", {});
  }));
  const scan = () => {
    const root = path.join(STATE, "sessions");
    if (fs.existsSync(root)) for (const name of fs.readdirSync(root)) handle(path.join(root, name)).catch((e) => note("handle error " + e.message));
  };
  const watcher = vscode.workspace.createFileSystemWatcher(new vscode.RelativePattern(vscode.Uri.file(STATE), "sessions/*/request.json"));
  watcher.onDidCreate((uri) => handle(path.dirname(uri.fsPath)).catch((e) => note("handle error " + e.message)));
  add(watcher);
  note("activated");
  scan(); // requests published before activation
  const timer = setInterval(() => {
    const session = vscode.debug.activeDebugSession;
    const control = (name) => session && session.configuration.atcSessionDir && path.join(session.configuration.atcSessionDir, name);
    for (const [name, run] of Object.entries({
      "control-stop": () => vscode.debug.stopDebugging(session),
      "control-pause": () => vscode.commands.executeCommand("workbench.action.debug.pause"),
    })) {
      if (control(name) && fs.existsSync(control(name))) {
        fs.unlinkSync(control(name));
        run();
      }
    }
    if (fs.existsSync(path.join(STATE, `quit-${INSTANCE}`))) {
      clearInterval(timer);
      vscode.commands.executeCommand("workbench.action.quit");
    }
  }, 200);
}

module.exports = { activate, deactivate() {} };
