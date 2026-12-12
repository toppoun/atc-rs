// DBG1-WA PoC extension (temporary, not product code).
// It starts sessions that wa_vscode.py publishes, runs the commands that the script asks for, and records
// with one clock what VS Code asks of the adapter, what the adapter answers, and how the adapter host ends.
// Tool locations come from this extension's environment, never from a request.
const vscode = require("vscode");
const fs = require("fs");
const path = require("path");

const STATE = process.env.ATC_WA_STATE;
const PYTHON = process.env.ATC_WA_PYTHON;
const HOST = process.env.ATC_WA_HOST;
const HOOK = process.env.ATC_WA_HOOK;
const GDB = process.env.ATC_WA_GDB;

const sessions = new Map(); // atc session directory -> { starts, debugSession }
const handled = new Set();

// The same clock as Python's time.monotonic().
const now = () => Number(process.hrtime.bigint()) / 1e9;

function trace(directory, event, body = {}) {
  fs.appendFileSync(path.join(directory, "trace.jsonl"), JSON.stringify({ t: now(), event, ...body }) + "\n");
}

async function start(directory) {
  const request = JSON.parse(fs.readFileSync(path.join(directory, "request.json"), "utf8"));
  sessions.set(directory, { starts: 0, debugSession: undefined });
  vscode.debug.removeBreakpoints(vscode.debug.breakpoints);
  if (request.breakpoints.length > 0) {
    const at = ({ source, line }) => new vscode.SourceBreakpoint(new vscode.Location(vscode.Uri.file(source), new vscode.Position(line - 1, 0)));
    vscode.debug.addBreakpoints(request.breakpoints.map(at));
    await vscode.window.showTextDocument(vscode.Uri.file(request.breakpoints[0].source));
  }
  const started = await vscode.debug.startDebugging(vscode.workspace.workspaceFolders[0], {
    type: "atc-wa",
    request: "launch",
    name: "atc wa",
    program: request.program,
    args: request.args,
    cwd: request.cwd,
    internalConsoleOptions: "neverOpen",
    directory,
    hostOptions: request.hostOptions ?? [],
  });
  trace(directory, "startDebugging", { started });
}

const COMMANDS = {
  "stop button": () => vscode.commands.executeCommand("workbench.action.debug.stop"),
  "restart button": () => vscode.commands.executeCommand("workbench.action.debug.restart"),
  continue: () => vscode.commands.executeCommand("workbench.action.debug.continue"),
  // What the product does when atc asks for the end (stop.json).
  stopDebugging: (session) => vscode.debug.stopDebugging(session.debugSession),
};

function poll() {
  if (fs.existsSync(path.join(STATE, "quit"))) return vscode.commands.executeCommand("workbench.action.quit");
  for (const name of fs.readdirSync(path.join(STATE, "sessions"))) {
    const directory = path.join(STATE, "sessions", name);
    if (!handled.has(directory) && fs.existsSync(path.join(directory, "request.json"))) {
      handled.add(directory);
      start(directory).catch((error) => trace(directory, "start failed", { message: String(error) }));
    }
    const control = path.join(directory, "control");
    if (fs.existsSync(control)) {
      const command = fs.readFileSync(control, "utf8");
      fs.rmSync(control);
      trace(directory, `command: ${command}`);
      Promise.resolve(COMMANDS[command](sessions.get(directory)))
        .then(() => trace(directory, `done: ${command}`))
        .catch((error) => trace(directory, `failed: ${command}`, { message: String(error) }));
    }
  }
}

function activate(context) {
  if (!STATE) return;
  context.subscriptions.push(
    vscode.debug.registerDebugAdapterDescriptorFactory("atc-wa", {
      createDebugAdapterDescriptor(debugSession) {
        const { directory, hostOptions } = debugSession.configuration;
        const session = sessions.get(directory);
        session.debugSession = debugSession;
        session.starts += 1;
        trace(directory, "describe", { start: session.starts, session: debugSession.id });
        const args = ["-I", "-B", "-u", HOST, "--session", directory, "--start", String(session.starts), ...hostOptions, "--", GDB, "-q", "-x", HOOK, "-i=dap"];
        return new vscode.DebugAdapterExecutable(PYTHON, args, { cwd: path.dirname(PYTHON) });
      },
    }),
    vscode.debug.registerDebugAdapterTrackerFactory("atc-wa", {
      createDebugAdapterTracker(debugSession) {
        const { directory } = debugSession.configuration;
        const start = sessions.get(directory).starts;
        const names = new Map();
        const note = (event, body = {}) => trace(directory, event, { start, ...body });
        return {
          onWillReceiveMessage(message) {
            names.set(message.seq, message.command);
            if (["launch", "terminate", "disconnect", "restart", "continue"].includes(message.command)) {
              const { restart, terminateDebuggee } = message.arguments ?? {};
              note(`> ${message.command}`, message.command === "launch" ? {} : { restart, terminateDebuggee });
            }
          },
          onDidSendMessage(message) {
            if (message.type === "response" && ["launch", "terminate", "disconnect"].includes(message.command)) {
              note(`< ${message.command}`, { success: message.success, message: message.message });
            }
            if (message.type !== "event") return;
            const body = message.body ?? {};
            if (message.event === "stopped") note("stopped", { reason: body.reason, hit: body.hitBreakpointIds });
            if (message.event === "exited") note("exited", { exitCode: body.exitCode });
            if (["process", "terminated"].includes(message.event)) note(message.event);
          },
          onWillStopSession: () => note("onWillStopSession"),
          onError: (error) => note("onError", { message: error.message }),
          onExit: (code, signal) => note("onExit", { code, signal }),
        };
      },
    }),
    vscode.debug.onDidStartDebugSession((s) => s.configuration.directory && trace(s.configuration.directory, "onDidStartDebugSession")),
    vscode.debug.onDidTerminateDebugSession((s) => s.configuration.directory && trace(s.configuration.directory, "onDidTerminateDebugSession"))
  );
  const timer = setInterval(poll, 50);
  context.subscriptions.push({ dispose: () => clearInterval(timer) });
  fs.writeFileSync(path.join(STATE, "active"), "");
}

module.exports = { activate };
