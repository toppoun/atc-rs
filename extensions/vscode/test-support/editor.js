"use strict";

// What the tests of the receiver run against: the parts of the VS Code API that the extension uses,
// a fake atc that is an executable on every system (`fake-atc.js`), and a state directory in the
// place where this system has it.

const assert = require("node:assert/strict");
const { spawn } = require("node:child_process");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");

const protocol = require("../lib/protocol");
const receiver = require("../lib/receiver");

const ID = "0123456789abcdef0123456789abcdef";
const LIMIT = 10000;
const WINDOWS = process.platform === "win32";
/** What atc asks for on this system. */
const ADAPTER = WINDOWS ? "gdb" : "lldb-dap";

async function until(what, poll) {
  const deadline = Date.now() + LIMIT;
  for (;;) {
    const value = poll();
    if (value) return value;
    if (Date.now() > deadline) throw new Error(`timed out waiting for ${what}`);
    await new Promise((resolve) => setTimeout(resolve, 10));
  }
}

let shared;

/**
 * A copy of Node.js named atc, made once for this test file, which runs `fake-atc.js` first. It
 * answers from `ATC_FAKE`: the tests of one file run one after another, and each sets its own.
 */
function fakeAtc() {
  if (shared) return shared;
  const directory = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "atc-extension-fake-")));
  shared = path.join(directory, WINDOWS ? "atc.exe" : "atc");
  // A copy, never a link: nothing here may change the Node.js of the machine. APFS clones it.
  fs.copyFileSync(process.execPath, shared, fs.constants.COPYFILE_FICLONE);
  fs.chmodSync(shared, 0o700);
  process.env.NODE_OPTIONS = `--require ${JSON.stringify(path.join(__dirname, "fake-atc.js"))}`;
  process.on("exit", () => fs.rmSync(directory, { recursive: true, force: true }));
  return shared;
}

/**
 * Keeps `file` from being read, but not from being looked at, until the returned function is
 * awaited: another program holds it without sharing it on Windows (which no right of an
 * administrator passes by), and it has no permissions on macOS.
 * @returns {Promise<() => Promise<void>>}
 */
async function unreadable(file) {
  if (!WINDOWS) {
    fs.chmodSync(file, 0o000);
    return async () => fs.chmodSync(file, 0o600);
  }
  const holder = spawn(
    "powershell.exe",
    [
      "-NoProfile",
      "-NonInteractive",
      "-Command",
      "$f = [IO.File]::Open($env:ATC_HELD, 'Open', 'Read', 'None'); [Console]::Out.WriteLine('held'); " +
        "[void][Console]::In.ReadLine(); $f.Close()",
    ],
    { env: { ...process.env, ATC_HELD: file }, stdio: ["pipe", "pipe", "inherit"] },
  );
  const ended = new Promise((resolve) => holder.on("exit", resolve));
  await new Promise((resolve, reject) => {
    holder.on("error", reject);
    holder.on("exit", (code) => reject(new Error(`the holder ended with ${code}`)));
    holder.stdout.on("data", (data) => String(data).includes("held") && resolve());
  });
  let released = false;
  // As often as it is called. A test calls it also when it failed (in `finally`), or nothing would
  // end the holder.
  return async () => {
    if (!released) {
      released = true;
      holder.stdin.end("\n");
    }
    await ended;
  };
}

/** The parts of the VS Code API that the extension uses. */
class FakeEditor {
  constructor(folders, executable) {
    this.started = [];
    this.stopped = [];
    this.errors = [];
    this.warnings = [];
    this.startResult = true;
    this.executable = executable;
    const disposable = { dispose() {} };
    const register = (name) => (type, value) => {
      assert.equal(type, "atc");
      this[name] = value;
      return disposable;
    };
    this.vscode = {
      DebugAdapterExecutable: class {
        constructor(command, args, options) {
          Object.assign(this, { command, args, options });
        }
      },
      window: {
        showErrorMessage: (message) => this.errors.push(message),
        showWarningMessage: async (message) => void this.warnings.push(message),
      },
      workspace: {
        workspaceFolders: folders.map((fsPath) => ({ uri: { scheme: "file", fsPath } })),
        textDocuments: [],
        getConfiguration: (section) => {
          assert.equal(section, "atc");
          return { get: (name) => (assert.equal(name, "executablePath"), this.executable) };
        },
        onDidChangeWorkspaceFolders: (listener) => ((this.foldersChanged = listener), disposable),
        onDidChangeConfiguration: (listener) => ((this.configurationChanged = listener), disposable),
      },
      debug: {
        registerDebugConfigurationProvider: register("provider"),
        registerDebugAdapterDescriptorFactory: register("factory"),
        registerDebugAdapterTrackerFactory: register("trackers"),
        onDidTerminateDebugSession: (listener) => ((this.terminated = listener), disposable),
        startDebugging: async (folder, configuration, options) => {
          this.started.push({ folder, configuration, options });
          return this.startResult;
        },
        stopDebugging: async (session) => void this.stopped.push(session),
      },
    };
  }

  /** The user changes `atc.executablePath`. */
  setExecutable(executable) {
    this.executable = executable;
    this.configurationChanged({ affectsConfiguration: (name) => name === "atc.executablePath" });
  }
}

/**
 * A temporary directory with a contest, a state directory, and atc, and windows that run the
 * extension as `extension.js` does.
 */
function setUp(t, { answer = { protocol: 2, status: "ready" }, folder = (contest) => contest, restartLimit } = {}) {
  const root = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "atc-extension-")));
  const environment = { XDG_STATE_HOME: path.join(root, "state") };
  const directory = path.join(root, "state", "atc", "debugger");
  const state = {
    editors: path.join(directory, "editors"),
    requests: path.join(directory, "requests"),
    sessions: path.join(directory, "sessions"),
  };
  const contest = path.join(root, "work 日本語", "abc");
  fs.mkdirSync(contest, { recursive: true });
  const executable = fakeAtc();
  process.env.ATC_FAKE = root;
  fs.writeFileSync(path.join(root, "answer"), typeof answer === "string" ? answer : JSON.stringify(answer));
  const windows = [];
  const logged = [];
  /**
   * A window with `folders`, whose extension has started, or tried to. `prepare` changes the window
   * before the extension starts, and `meanwhile` acts while it starts.
   */
  const open = async (folders = [folder(contest)], command = executable, { prepare, meanwhile, retryDelay } = {}) => {
    const editor = new FakeEditor(folders, command);
    prepare?.(editor);
    const activation = receiver.activate(editor.vscode, {
      version: "0.0.1",
      log: (line) => logged.push(line),
      error: (line) => logged.push(line),
      environment,
      restartLimit,
      retryDelay,
    });
    windows.push(activation);
    meanwhile?.(editor);
    await activation.ready;
    editor.activation = activation;
    // Also once it starts later.
    Object.defineProperty(editor, "receiver", { get: () => activation.receiver() });
    return editor;
  };
  t.after(() => {
    for (const window of windows) window.dispose();
    fs.rmSync(root, { recursive: true, force: true });
  });
  const sessionDirectory = path.join(state.sessions, ID);
  const request = (change = {}) => {
    for (const name of ["replies", "status"]) fs.mkdirSync(path.join(sessionDirectory, name), { recursive: true });
    protocol.publish(path.join(state.requests, `${ID}.json`), {
      protocol: 2,
      session: ID,
      name: "atc: A.cpp (Sample 1)",
      language: "cpp",
      adapter: ADAPTER,
      contestDirectory: contest,
      source: path.join(contest, "A.cpp"),
      sourceSha256: "0".repeat(64),
      ...change,
    });
  };
  const notices = () =>
    fs
      .readdirSync(path.join(sessionDirectory, "status"))
      .filter((name) => /^[0-9]+\.json$/.test(name))
      .sort((left, right) => parseInt(left) - parseInt(right))
      .map((name) => protocol.read(path.join(sessionDirectory, "status", name)));
  const replies = () =>
    fs
      .readdirSync(path.join(sessionDirectory, "replies"))
      .map((name) => protocol.read(path.join(sessionDirectory, "replies", name)).message);
  /** What atc was asked, without the question for the state directory, which only Windows asks. */
  const calls = () =>
    fs
      .readFileSync(path.join(root, "calls"), "utf8")
      .split("\n")
      .filter((line) => line && line !== "debugger state");
  return { root, state, contest, executable, directory: sessionDirectory, logged, open, request, notices, replies, calls };
}

module.exports = { ADAPTER, FakeEditor, ID, LIMIT, WINDOWS, fakeAtc, setUp, unreadable, until };
