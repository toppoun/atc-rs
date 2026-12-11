// DBG0-W2 PoC extension (temporary, not product code).
// File protocol: <state>/sessions/<id>/request.json (published atomically by the owner),
// claim (exclusive create), status/*.json (one atomically written file per event),
// gen/<n>.request -> gen/<n>.ready (generation handshake), owner.lock (held by the owner).
// Tool locations come from this extension's environment, never from a request.
const vscode = require("vscode");
const fs = require("fs");
const path = require("path");

const STATE = process.env.ATC_W2_STATE;
const INSTANCE = process.env.ATC_W2_INSTANCE || "i1";
const GDB = process.env.ATC_DBG0_GDB || "C:\\msys64\\ucrt64\\bin\\gdb.exe";
const PY = process.env.ATC_W2_PY;
const HOST = process.env.ATC_W2_HOST_SCRIPT;
const SAFE = process.env.ATC_W2_SAFE_PRINTERS;
const PROTOCOL = 1;
const PIPE = /^\\\\\.\\pipe\\atc-dbg-[0-9a-f]{12,32}-(out|err)$/;

const result = { instance: INSTANCE, steps: [], decisions: {}, resolveCalls: 0, resolveSubstitutedCalls: 0, factory: [], trackers: [] };
const handled = new Set();
const gens = new Map(); // DebugSession.id -> latest generation
let statusSeq = 0;

function atomicWrite(file, obj) {
  const tmp = `${file}.${process.pid}.tmp`;
  fs.writeFileSync(tmp, JSON.stringify(obj, null, 1));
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
  fs.mkdirSync(dir, { recursive: true });
  const name = `${String(Date.now()).padStart(14, "0")}-${String(statusSeq).padStart(4, "0")}-${INSTANCE}-${event}.json`;
  atomicWrite(path.join(dir, name), { instance: INSTANCE, event, ...body });
}
function samePath(a, b) {
  return path.resolve(a).toLowerCase() === path.resolve(b).toLowerCase();
}
function inside(dir, file) {
  const rel = path.relative(path.resolve(dir), path.resolve(file));
  return rel !== "" && !rel.startsWith("..") && !path.isAbsolute(rel);
}
function ownerAlive(sessionDir) {
  try {
    fs.closeSync(fs.openSync(path.join(sessionDir, "owner.lock"), "r+"));
    return false; // nobody holds it
  } catch (e) {
    return e.code === "EBUSY" || e.code === "EPERM";
  }
}
function sleep(ms) {
  return new Promise((r) => setTimeout(r, ms));
}
async function waitFile(file, ms) {
  const end = Date.now() + ms;
  while (Date.now() < end) {
    if (fs.existsSync(file)) return true;
    await sleep(50);
  }
  return false;
}

function validate(req, sessionDir) {
  if (req.protocol !== PROTOCOL) return `unsupported protocol ${req.protocol}`;
  const folders = vscode.workspace.workspaceFolders || [];
  if (!folders.some((f) => samePath(f.uri.fsPath, req.workspaceRoot))) return "workspace does not match this window";
  if (!ownerAlive(sessionDir)) return "stale request: owner lock is not held";
  for (const key of ["program", "stdin"]) {
    const value = req[key];
    if (typeof value !== "string" || !inside(sessionDir, value) || !fs.statSync(value, { throwIfNoEntry: false })?.isFile()) {
      return `${key} must be a regular file inside the session directory`;
    }
    if (value.includes('"')) return `${key} contains a quote`;
  }
  if (!PIPE.test(req.stdout || "") || !PIPE.test(req.stderr || "")) return "stdout/stderr must be atc pipe names";
  if (req.programArgs && (!inside(sessionDir, req.programArgs) || req.programArgs.includes('"'))) return "programArgs must be a path inside the session directory";
  return null;
}

async function handle(sessionDir) {
  if (handled.has(sessionDir)) return;
  const reqPath = path.join(sessionDir, "request.json");
  if (!fs.existsSync(reqPath)) return;
  handled.add(sessionDir);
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
    fs.closeSync(fs.openSync(path.join(sessionDir, "claim"), "wx"));
    fs.writeFileSync(path.join(sessionDir, "claim"), INSTANCE);
  } catch (e) {
    result.decisions[req.sessionId] = "claim lost (" + e.code + ")";
    return note(`claim lost ${req.sessionId}`);
  }
  result.decisions[req.sessionId] = "claimed";
  status(sessionDir, "claimed", {});
  const poc = req.poc || {};
  if (poc.breakpoint) {
    const uri = vscode.Uri.file(poc.breakpoint.source);
    vscode.debug.addBreakpoints([new vscode.SourceBreakpoint(new vscode.Location(uri, new vscode.Position(poc.breakpoint.line - 1, 0)))]);
    await vscode.window.showTextDocument(uri);
  }
  const args = `${req.programArgs ? `"${req.programArgs}" ` : ""}< "${req.stdin}" > ${req.stdout} 2> ${req.stderr}`;
  const ok = await vscode.debug.startDebugging(vscode.workspace.workspaceFolders[0], {
    type: "atc-gdb",
    request: "launch",
    name: `atc debug ${req.sessionId}`,
    program: req.program,
    args,
    cwd: sessionDir,
    atcSessionId: req.sessionId,
    atcSessionDir: sessionDir,
    atcMode: poc.mode || "run",
    atcAdapterHost: !!poc.adapterHost,
    atcSafePrinters: !!poc.safePrinters,
  });
  status(sessionDir, "startDebugging", { ok });
}

function scan() {
  const root = path.join(STATE, "sessions");
  if (!fs.existsSync(root)) return;
  for (const name of fs.readdirSync(root)) handle(path.join(root, name));
}

function activate(context) {
  if (!STATE) return;
  note("activated");

  context.subscriptions.push(
    vscode.debug.registerDebugConfigurationProvider("atc-gdb", {
      resolveDebugConfiguration(folder, config) {
        result.resolveCalls += 1;
        note("resolveDebugConfiguration");
        return config;
      },
      resolveDebugConfigurationWithSubstitutedVariables(folder, config) {
        result.resolveSubstitutedCalls += 1;
        return config;
      },
    })
  );

  context.subscriptions.push(
    vscode.debug.registerDebugAdapterDescriptorFactory("atc-gdb", {
      async createDebugAdapterDescriptor(session) {
        const cfg = session.configuration;
        const gen = (gens.get(session.id) || 0) + 1;
        gens.set(session.id, gen);
        result.factory.push({ session: session.id, gen });
        // Generation handshake: the owner arms the outputs for this generation, then answers.
        const genDir = path.join(cfg.atcSessionDir, "gen");
        fs.mkdirSync(genDir, { recursive: true });
        fs.closeSync(fs.openSync(path.join(genDir, `${gen}.request`), "wx"));
        status(cfg.atcSessionDir, "adapter-requested", { gen });
        const ready = await waitFile(path.join(genDir, `${gen}.ready`), 5000);
        if (!ready) {
          status(cfg.atcSessionDir, "generation-timeout", { gen });
          throw new Error(`owner did not arm generation ${gen}`);
        }
        const gdbArgs = ["-q", ...(cfg.atcSafePrinters && SAFE ? ["-x", SAFE] : []), "-i=dap"];
        note(`descriptor gen ${gen} host=${cfg.atcAdapterHost}`);
        if (cfg.atcAdapterHost) {
          const lock = path.join(cfg.atcSessionDir, `adapter-${gen}.lock`);
          return new vscode.DebugAdapterExecutable(PY, ["-I", "-B", "-u", HOST, "--lock", lock, GDB, ...gdbArgs], { cwd: cfg.atcSessionDir });
        }
        return new vscode.DebugAdapterExecutable(GDB, gdbArgs, { cwd: cfg.atcSessionDir });
      },
    })
  );

  context.subscriptions.push(
    vscode.debug.registerDebugAdapterTrackerFactory("atc-gdb", {
      createDebugAdapterTracker(session) {
        const cfg = session.configuration;
        const gen = gens.get(session.id);
        result.trackers.push({ session: session.id, gen });
        let stops = 0;
        return {
          onWillReceiveMessage(m) {
            if (m.type === "request" && (m.command === "launch" || m.command === "restart" || m.command === "disconnect" || m.command === "terminate")) {
              status(cfg.atcSessionDir, "request-" + m.command, { gen, arguments: m.arguments && { restart: m.arguments.restart } });
            }
          },
          onDidSendMessage(m) {
            if (m.type !== "event") return;
            if (m.event === "process") status(cfg.atcSessionDir, "process", { gen, pid: m.body.systemProcessId });
            if (m.event === "exited") status(cfg.atcSessionDir, "exited", { gen, exitCode: m.body.exitCode });
            if (m.event === "stopped") {
              stops += 1;
              status(cfg.atcSessionDir, "stopped", { gen, reason: m.body.reason, stops });
              const n = stops;
              setTimeout(async () => {
                if (cfg.atcMode === "hold" && n === 1) {
                  // Expand the first scope with VS Code's own list commands, for a screenshot of the
                  // standard Variables view (this window only; no input is sent from outside).
                  try {
                    await vscode.commands.executeCommand("workbench.debug.action.focusVariablesView");
                    await vscode.commands.executeCommand("list.focusFirst");
                    await vscode.commands.executeCommand("list.expand");
                    status(cfg.atcSessionDir, "variables-expanded", { gen });
                  } catch (e) {
                    status(cfg.atcSessionDir, "variables-expand-failed", { gen, message: String(e) });
                  }
                  return;
                }
                if (cfg.atcMode === "restart" && gen === 1 && n === 1) {
                  await vscode.commands.executeCommand("workbench.action.debug.restart");
                } else if (cfg.atcMode === "restart") {
                  vscode.debug.removeBreakpoints(vscode.debug.breakpoints);
                  await vscode.commands.executeCommand("workbench.action.debug.continue");
                }
              }, 300);
            }
          },
          onExit(code, signal) {
            status(cfg.atcSessionDir, "adapter-exit", { gen, code, signal });
          },
        };
      },
    })
  );

  context.subscriptions.push(
    vscode.debug.onDidStartDebugSession((s) => {
      if (s.configuration.atcMode === "cancel") {
        note("cancel: stopDebugging right after start");
        vscode.debug.stopDebugging(s);
      }
    })
  );
  context.subscriptions.push(
    vscode.debug.onDidTerminateDebugSession((s) => {
      if (s.configuration.atcSessionDir) status(s.configuration.atcSessionDir, "session-terminated", { gen: gens.get(s.id) });
    })
  );

  const watcher = vscode.workspace.createFileSystemWatcher(new vscode.RelativePattern(vscode.Uri.file(STATE), "sessions/*/request.json"));
  watcher.onDidCreate((uri) => handle(path.dirname(uri.fsPath)));
  context.subscriptions.push(watcher);
  scan(); // requests published before activation

  const quit = setInterval(() => {
    if (fs.existsSync(path.join(STATE, `quit-${INSTANCE}`))) {
      clearInterval(quit);
      note("quit requested");
      vscode.commands.executeCommand("workbench.action.quit");
    }
  }, 200);
}

function deactivate() {}

module.exports = { activate, deactivate };
