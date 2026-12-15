// @ts-check
"use strict";

// Takes debug requests of atc for the folders of this window and runs them in VS Code's
// debug UI. atc owns the session: this side claims it, starts it, reports what it sees, and
// ends it when asked.

const { execFile } = require("node:child_process");
const crypto = require("node:crypto");
const fs = require("node:fs");
const path = require("node:path");

const adapters = require("./adapters");
const protocol = require("./protocol");

/** Finds requests that the directory watch missed. */
const SCAN_INTERVAL = 2000;

/** How often a running session looks for the request to stop. */
const STOP_INTERVAL = 200;

/** How long atc may take to answer `check` and `state`. */
const CHECK_TIMEOUT = 10000;

/** How long VS Code may take to start the next adapter of a Restart. atc waits as long. */
const RESTART_LIMIT = 20000;

/** The systems on which atc has a debugger. */
const SYSTEMS = ["darwin", "win32"];

/**
 * @typedef {object} Session
 * @property {protocol.Notices} notices
 * @property {string} directory
 * @property {string} adapter The kind of debug adapter that the request named.
 * @property {adapters.Place} place
 * @property {number} starts Adapters that VS Code started for the session so far.
 * @property {boolean} replacing VS Code ends the current adapter for a Restart and starts another one.
 * @property {NodeJS.Timeout} [restartTimer] Ends the session if the next adapter does not come.
 * @property {import("vscode").DebugSession} [debugSession]
 * @property {NodeJS.Timeout} timer
 * @property {boolean} stopping
 */

/**
 * Runs `atc` with `args`. On Windows a name without a directory is looked for in the working
 * directory before `PATH`, so it runs in the system's directory there, as the host does.
 * @param {string} executable
 * @param {string[]} args
 * @returns {Promise<{ error: Error | null, stdout: string }>}
 */
function runAtc(executable, args) {
  const options = process.platform === "win32" ? { cwd: adapters.systemDirectory() } : {};
  return new Promise((resolve) => {
    execFile(executable, args, { timeout: CHECK_TIMEOUT, ...options }, (error, stdout) =>
      resolve({ error, stdout: String(stdout) }),
    );
  });
}

/** @param {string} executable */
function missingAtc(executable) {
  return `VS Code cannot find ${JSON.stringify(executable)}; set "atc.executablePath" to the absolute path of atc`;
}

/** @param {string} executable */
function otherAtc(executable) {
  return `${JSON.stringify(executable)} does not match this version of the extension; check "atc.executablePath"`;
}

/** Why atc could not be used; the user is told, since the setting of atc may be the cause. */
class AtcUnusable extends Error {}

/**
 * Opens the state directory of the debugger on `platform`. On macOS this extension makes and checks
 * it. On Windows atc does (`atc debugger state`, DBG1_WINDOWS_SPEC.md 8.1), and this takes the place
 * that atc names: it decides neither the place nor who may use it.
 * @param {string} platform
 * @param {string} executable
 * @param {{ environment?: NodeJS.ProcessEnv, home?: string }} [options]
 * @returns {Promise<protocol.State>}
 */
async function openStateFor(platform, executable, { environment, home } = {}) {
  if (platform !== "win32") return protocol.openState(protocol.stateDirectory(environment, home));
  const { error, stdout } = await runAtc(executable, ["debugger", "state"]);
  if (protocol.codeOf(error) === "ENOENT") throw new AtcUnusable(missingAtc(executable));
  let answer;
  try {
    answer = JSON.parse(stdout);
  } catch {
    // An atc without this command prints a usage error instead.
  }
  if (error || answer?.protocol !== protocol.PROTOCOL) throw new AtcUnusable(otherAtc(executable));
  if (answer.status !== "ready" || typeof answer.directory !== "string") {
    throw new AtcUnusable(`atc cannot use the state of its debugger: ${answer.message}`);
  }
  return protocol.adoptState(answer.directory);
}

/** Whether `inner` is `outer` or inside it, as paths of this system compare. @param {string} outer @param {string} inner */
function contains(outer, inner) {
  const relative = path.relative(outer, inner);
  return relative === "" || (!path.isAbsolute(relative) && relative !== ".." && !relative.startsWith(`..${path.sep}`));
}

/** @param {string} left @param {string} right */
function samePath(left, right) {
  return path.relative(left, right) === "";
}

/**
 * Whether `file` exists, without following it. `undefined` when that cannot be told.
 * @param {string} file
 */
function exists(file) {
  try {
    fs.lstatSync(file);
    return true;
  } catch (error) {
    return protocol.codeOf(error) === "ENOENT" ? false : undefined;
  }
}

class Receiver {
  /**
   * @param {typeof import("vscode")} vscode
   * @param {{ version: string, state: protocol.State, log?: (line: string) => void, restartLimit?: number }} options
   */
  constructor(vscode, { version, state, log = () => {}, restartLimit = RESTART_LIMIT }) {
    this.vscode = vscode;
    this.version = version;
    this.log = log;
    this.restartLimit = restartLimit;
    this.instance = `${process.pid}-${crypto.randomBytes(8).toString("hex")}`;
    this.state = state;
    /** @type {Map<string, Session>} Sessions that this window claimed and that have not ended. */
    this.sessions = new Map();
    /** @type {Set<string>} Requests that were answered or belong to another window. */
    this.seen = new Set();
    /** @type {import("vscode").Disposable[]} */
    this.disposables = [];
  }

  start() {
    const { debug, workspace } = this.vscode;
    this.removeDeadRegistrations();
    this.register();
    this.disposables.push(
      workspace.onDidChangeWorkspaceFolders(() => {
        this.seen.clear();
        this.register();
        this.scan();
      }),
      debug.registerDebugConfigurationProvider("atc", {
        resolveDebugConfiguration: (_folder, configuration) => this.resolve(configuration),
      }),
      debug.registerDebugAdapterDescriptorFactory("atc", {
        createDebugAdapterDescriptor: (session) => this.describe(session),
      }),
      debug.registerDebugAdapterTrackerFactory("atc", {
        createDebugAdapterTracker: (session) => this.track(session),
      }),
      debug.onDidTerminateDebugSession((session) => this.ended(session.configuration.atcSession)),
    );
    const watcher = fs.watch(this.state.requests, () => this.scan());
    watcher.on("error", (error) => this.log(`cannot watch for requests: ${error.message}`));
    const timer = setInterval(() => this.scan(), SCAN_INTERVAL);
    this.disposables.push({ dispose: () => watcher.close() }, { dispose: () => clearInterval(timer) });
    this.scan();
  }

  dispose() {
    for (const disposable of this.disposables.splice(0)) disposable.dispose();
    for (const session of this.sessions.values()) {
      clearInterval(session.timer);
      clearTimeout(session.restartTimer);
    }
    this.sessions.clear();
    fs.rmSync(this.registration(), { force: true });
  }

  registration() {
    return path.join(this.state.editors, `${this.instance}.json`);
  }

  /** Lets atc tell a missing extension from a window that shows something else. */
  register() {
    protocol.replace(this.registration(), {
      protocol: protocol.PROTOCOL,
      instance: this.instance,
      version: this.version,
      pid: process.pid,
      workspaceFolders: this.folders().map((folder) => folder.real),
    });
  }

  /** Windows that were killed leave their registration. */
  removeDeadRegistrations() {
    for (const name of fs.readdirSync(this.state.editors)) {
      const pid = Number(/^([1-9][0-9]*)-[0-9a-f]+\.json$/.exec(name)?.[1]);
      if (!pid) continue;
      try {
        process.kill(pid, 0);
      } catch (error) {
        if (protocol.codeOf(error) === "ESRCH") fs.rmSync(path.join(this.state.editors, name), { force: true });
      }
    }
  }

  /** The local folders of this window, as it names them and without links. */
  folders() {
    return (this.vscode.workspace.workspaceFolders ?? [])
      .filter((folder) => folder.uri.scheme === "file")
      .flatMap((folder) => {
        try {
          return [{ folder, shown: folder.uri.fsPath, real: fs.realpathSync.native(folder.uri.fsPath) }];
        } catch {
          return [];
        }
      });
  }

  /**
   * The innermost folder that contains the contest. Paths are compared as the system does, so
   * neither another drive nor a directory with a longer name counts, and on Windows letter case
   * does not matter. @param {string} contestDirectory
   */
  folderOf(contestDirectory) {
    return this.folders()
      .filter(({ real }) => contains(real, contestDirectory))
      .sort((left, right) => right.real.length - left.real.length)[0];
  }

  scan() {
    let names;
    try {
      names = fs.readdirSync(this.state.requests);
    } catch (error) {
      this.log(`cannot look for requests: ${error}`);
      return;
    }
    const sessions = names.map((name) => /^([0-9a-f]{32})\.json$/.exec(name)?.[1]).filter((id) => id !== undefined);
    for (const id of this.seen) {
      if (!sessions.includes(id)) this.seen.delete(id);
    }
    for (const id of sessions) {
      if (this.seen.has(id)) continue;
      this.seen.add(id);
      this.receive(id).catch((error) => this.log(`request ${id}: ${error}`));
    }
  }

  /** @param {string} id */
  async receive(id) {
    let value;
    try {
      value = protocol.read(path.join(this.state.requests, `${id}.json`));
    } catch (error) {
      // A request that cannot be read now is read again at the next look.
      if (!(error instanceof protocol.InvalidFile)) this.seen.delete(id);
      throw error;
    }
    const request = protocol.parseRequest(value, id);
    const folder = request && this.folderOf(request.contestDirectory);
    // Not a request of this version, or one for another window.
    if (!request || !folder) return;

    const directory = path.join(this.state.sessions, id);
    /** @type {adapters.Place} */
    const place = {
      session: id,
      sessionDirectory: directory,
      contestDirectory: request.contestDirectory,
      shownDirectory: path.join(folder.shown, path.relative(folder.real, request.contestDirectory)),
    };
    const problem = this.problemOf(request, place) ?? (await this.check(id));
    if (problem !== undefined) {
      this.log(`request ${id} refused: ${problem}`);
      protocol.publish(path.join(directory, "replies", `${this.instance}.json`), { message: problem });
      return;
    }
    if (!protocol.publish(path.join(directory, "claim.json"), { session: id, instance: this.instance })) return;

    /** @type {Session} */
    const session = {
      notices: new protocol.Notices(directory),
      directory,
      adapter: request.adapter,
      place,
      starts: 0,
      replacing: false,
      stopping: false,
      timer: setInterval(() => this.stopIfAsked(id), STOP_INTERVAL),
    };
    this.sessions.set(id, session);
    const configuration = adapters.configuration(request, place);
    let message = "VS Code did not start the debug session";
    let started = false;
    try {
      // The program was built already, so saving files now would only make them differ.
      started = await this.vscode.debug.startDebugging(folder.folder, configuration, { suppressSaveBeforeStart: true });
    } catch (error) {
      message = String(error);
    }
    // Unless the session was ended meanwhile, which said so already.
    if (!started && this.sessions.get(id) === session) {
      session.notices.send(session.starts, "startFailed", { message });
      this.forget(id);
    }
  }

  /**
   * Why this window cannot run a request that belongs to it.
   * @param {protocol.Request} request
   * @param {adapters.Place} place
   */
  problemOf(request, place) {
    if (!adapters.isKnown(request.adapter)) {
      return `this version of the extension does not know the debug adapter ${JSON.stringify(request.adapter)}`;
    }
    const problem = adapters.problemOf(request, place);
    if (problem !== undefined) return problem;
    const shown = path.join(place.shownDirectory, path.basename(request.source));
    const unsaved = this.vscode.workspace.textDocuments.some(
      (document) => document.isDirty && [shown, request.source].some((file) => samePath(file, document.uri.fsPath)),
    );
    return unsaved ? `${path.basename(request.source)} has unsaved changes in VS Code; save it first` : undefined;
  }

  executable() {
    return executableOf(this.vscode);
  }

  /**
   * Asks atc whether the request is valid, its owner lives, and the source on disk is still the
   * one that was built. Returns what is wrong.
   * @param {string} id
   * @returns {Promise<string | undefined>}
   */
  async check(id) {
    const executable = this.executable();
    const { error, stdout } = await runAtc(executable, ["debugger", "check", "--session", id]);
    if (protocol.codeOf(error) === "ENOENT") return missingAtc(executable);
    let answer;
    try {
      answer = JSON.parse(stdout);
    } catch {
      // An atc without the debugger prints a usage error instead.
    }
    if (error || answer?.protocol !== protocol.PROTOCOL) return otherAtc(executable);
    return answer.status === "ready" ? undefined : String(answer.message);
  }

  /** Only sessions of atc can be started. @param {import("vscode").DebugConfiguration} configuration */
  resolve(configuration) {
    if (this.sessions.has(configuration.atcSession)) return configuration;
    this.vscode.window.showErrorMessage("Start the atc debugger from a terminal: atc debugger start <PROBLEM> --sample <N>");
    return undefined;
  }

  /**
   * Starts the host of an adapter: for the debug session, and again for each Restart in which VS Code
   * replaces the adapter. Each call is the next adapter of the session.
   * @param {import("vscode").DebugSession} debugSession
   */
  describe(debugSession) {
    const id = debugSession.configuration.atcSession;
    const session = this.sessions.get(id);
    if (!session) throw new Error("this debug session was not started by atc");
    clearTimeout(session.restartTimer);
    session.replacing = false;
    try {
      // VS Code ignores a Stop between two adapters, so atc's request to stop is carried out here.
      // What cannot be looked at cannot show that the session goes on.
      if (session.stopping || this.isAskedToStop(session) !== false) throw new Error("atc ended the debug session");
      const adapter = new this.vscode.DebugAdapterExecutable(
        this.executable(),
        ["debugger", "adapter-host", "--session", id, "--instance", this.instance, "--start", String(session.starts + 1)],
        { cwd: adapters.hostDirectory(session.adapter, session.place) },
      );
      session.debugSession = debugSession;
      session.starts += 1;
      return adapter;
    } catch (error) {
      // No adapter comes any more, and VS Code does not always say that its debug session ended:
      // nothing of the session stays here (L-2 of DBG1_WB_REVIEW_R1.md).
      session.notices.send(session.starts + 1, "ended");
      this.forget(id);
      throw error;
    }
  }

  /**
   * Reports what the editor asks of one adapter, and what it tells about the program. The program
   * itself is not judged by it.
   * @param {import("vscode").DebugSession} debugSession
   * @returns {import("vscode").DebugAdapterTracker | undefined}
   */
  track(debugSession) {
    const session = this.sessions.get(debugSession.configuration.atcSession);
    if (!session) return undefined;
    // VS Code makes the tracker of an adapter right after its descriptor.
    const start = session.starts;
    let restarts = 0;
    let disconnecting = false;
    let replaced = false;
    // The adapter failed or ended by itself (its host, or GDB). What the editor asks of it afterwards
    // is how VS Code cleans up, not a Stop or a Restart, and atc must not take it for one: an end
    // that was a failure would look like a Stop (DBG1_WINDOWS_SPEC.md 2.5).
    let failed = false;
    return {
      onWillReceiveMessage: (message) => {
        if (message.type !== "request" || replaced || failed) return;
        if (message.command === "restart") {
          // The adapter starts the program again itself.
          restarts += 1;
          session.notices.send(start, "restartRequested", { restarts });
        } else if (["disconnect", "terminate"].includes(message.command) && message.arguments?.restart === true) {
          // VS Code ends this adapter and starts another one. What it asks of this one afterwards is
          // part of the Restart.
          replaced = true;
          session.replacing = true;
          session.notices.send(start, "restartRequested", { restarts });
        } else if (["disconnect", "terminate"].includes(message.command) && !disconnecting) {
          disconnecting = true;
          session.notices.send(start, "disconnecting");
        }
      },
      onDidSendMessage: (message) => {
        if (message.type === "event" && message.event === "exited") {
          session.notices.send(start, "exited", { restarts, exitCode: message.body?.exitCode ?? 0 });
        }
      },
      onError: () => {
        failed = true;
      },
      onExit: () => {
        failed = true;
      },
    };
  }

  /**
   * Whether atc asked to end the session: with a file, or by being gone together with the session.
   * `undefined` when that cannot be told.
   * @param {Session} session
   */
  isAskedToStop(session) {
    const stop = exists(path.join(session.directory, "stop.json"));
    const there = exists(session.directory);
    if (stop === true || there === false) return true;
    return stop === undefined || there === undefined ? undefined : false;
  }

  /** @param {string} id */
  stopIfAsked(id) {
    const session = this.sessions.get(id);
    if (!session?.debugSession || session.stopping) return;
    if (this.isAskedToStop(session) === true) {
      session.stopping = true;
      Promise.resolve(this.vscode.debug.stopDebugging(session.debugSession)).catch((error) => this.log(`stop: ${error}`));
    }
  }

  /**
   * VS Code reports the end of the debug session, also between two adapters of a Restart.
   * @param {string} id
   */
  ended(id) {
    const session = this.sessions.get(id);
    if (!session) return;
    if (!session.replacing) {
      session.notices.send(session.starts, "ended");
      this.forget(id);
      return;
    }
    // The next adapter is about to start. If it does not, the session is over without it.
    clearTimeout(session.restartTimer);
    session.restartTimer = setTimeout(() => {
      session.notices.send(session.starts + 1, "ended");
      this.forget(id);
    }, this.restartLimit);
  }

  /** @param {string} id */
  forget(id) {
    const session = this.sessions.get(id);
    if (session) {
      clearInterval(session.timer);
      clearTimeout(session.restartTimer);
    }
    this.sessions.delete(id);
  }
}

/** @param {typeof import("vscode")} vscode */
function executableOf(vscode) {
  return vscode.workspace.getConfiguration("atc").get("executablePath", "atc") || "atc";
}

/**
 * Receives the requests of atc in this window once the state directory is open. If it cannot be
 * opened, says why, and tries again when `atc.executablePath` changes.
 * @param {typeof import("vscode")} vscode
 * @param {{ version: string, log: (line: string) => void, error: (line: string) => void, platform?: string,
 *   environment?: NodeJS.ProcessEnv, restartLimit?: number }} options
 */
function activate(vscode, { version, log, error, platform = process.platform, environment, restartLimit }) {
  /** @type {Receiver | undefined} */
  let receiver;
  /** @type {Promise<void> | undefined} */
  let opening;
  let disposed = false;
  const open = async () => {
    const executable = executableOf(vscode);
    try {
      const state = await openStateFor(platform, executable, { environment });
      if (disposed || receiver) return;
      receiver = new Receiver(vscode, { version, state, log, restartLimit });
      receiver.start();
    } catch (failure) {
      error(`atc debug requests cannot be received: ${/** @type {Error} */ (failure).message}`);
      if (failure instanceof AtcUnusable) void vscode.window.showWarningMessage(`atc Debugger: ${failure.message}`);
    }
  };
  const begin = () => {
    opening ??= open().finally(() => {
      opening = undefined;
    });
    return opening;
  };
  const watch = vscode.workspace.onDidChangeConfiguration((event) => {
    if (!receiver && event.affectsConfiguration("atc.executablePath")) void begin();
  });
  return {
    ready: SYSTEMS.includes(platform) ? begin() : Promise.resolve(),
    receiver: () => receiver,
    dispose() {
      disposed = true;
      watch.dispose();
      receiver?.dispose();
    },
  };
}

module.exports = { Receiver, activate, contains, openStateFor };
