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

const CHECK_TIMEOUT = 10000;

/**
 * @typedef {object} Session
 * @property {protocol.Notices} notices
 * @property {string} directory
 * @property {number} restarts Counted from 0 for the first start.
 * @property {import("vscode").DebugSession} [debugSession]
 * @property {NodeJS.Timeout} timer
 * @property {boolean} stopping
 */

class Receiver {
  /**
   * @param {typeof import("vscode")} vscode
   * @param {{ version: string, location?: ReturnType<typeof protocol.stateDirectory>, log?: (line: string) => void }} options
   */
  constructor(vscode, { version, location = protocol.stateDirectory(), log = () => {} }) {
    this.vscode = vscode;
    this.version = version;
    this.log = log;
    this.instance = `${process.pid}-${crypto.randomBytes(8).toString("hex")}`;
    this.state = protocol.openState(location);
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
    for (const session of this.sessions.values()) clearInterval(session.timer);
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

  /** The innermost folder that contains the contest. @param {string} contestDirectory */
  folderOf(contestDirectory) {
    return this.folders()
      .filter(({ real }) => contestDirectory === real || contestDirectory.startsWith(real.replace(/\/*$/, "/")))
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
    const request = protocol.parseRequest(protocol.read(path.join(this.state.requests, `${id}.json`)), id);
    const place = request && this.folderOf(request.contestDirectory);
    // Not a request of this version, or one for another window.
    if (!request || !place) return;

    const directory = path.join(this.state.sessions, id);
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
      restarts: 0,
      stopping: false,
      timer: setInterval(() => this.stopIfAsked(id), STOP_INTERVAL),
    };
    this.sessions.set(id, session);
    const configuration = adapters.configuration(request, {
      sessionDirectory: directory,
      contestDirectory: request.contestDirectory,
      shownDirectory: place.shown + request.contestDirectory.slice(place.real.length),
    });
    let message = "VS Code did not start the debug session";
    let started = false;
    try {
      // The program was built already, so saving files now would only make them differ.
      started = await this.vscode.debug.startDebugging(place.folder, configuration, { suppressSaveBeforeStart: true });
    } catch (error) {
      message = String(error);
    }
    if (!started) {
      session.notices.send("startFailed", { message });
      this.forget(id);
    }
  }

  /**
   * Why this window cannot run a request that belongs to it.
   * @param {protocol.Request} request
   * @param {{ shown: string, real: string }} place
   */
  problemOf(request, place) {
    if (!adapters.isKnown(request.adapter)) {
      return `this version of the extension does not know the debug adapter ${JSON.stringify(request.adapter)}`;
    }
    const shown = place.shown + request.source.slice(place.real.length);
    const unsaved = this.vscode.workspace.textDocuments.some(
      (document) => document.isDirty && [shown, request.source].includes(document.uri.fsPath),
    );
    return unsaved ? `${path.basename(request.source)} has unsaved changes in VS Code; save it first` : undefined;
  }

  executable() {
    return this.vscode.workspace.getConfiguration("atc").get("executablePath", "atc") || "atc";
  }

  /**
   * Asks atc whether the request is valid, its owner lives, and the source on disk is still the
   * one that was built. Returns what is wrong.
   * @param {string} id
   * @returns {Promise<string | undefined>}
   */
  check(id) {
    const executable = this.executable();
    return new Promise((resolve) => {
      execFile(executable, ["debugger", "check", "--session", id], { timeout: CHECK_TIMEOUT }, (error, stdout) => {
        if (protocol.codeOf(error) === "ENOENT") {
          resolve(`VS Code cannot find ${JSON.stringify(executable)}; set "atc.executablePath" to the absolute path of atc`);
          return;
        }
        let answer;
        try {
          answer = JSON.parse(stdout);
        } catch {
          // An atc without the debugger prints a usage error instead.
        }
        if (error || answer?.protocol !== protocol.PROTOCOL) {
          resolve(`${JSON.stringify(executable)} does not match this version of the extension; check "atc.executablePath"`);
        } else {
          resolve(answer.status === "ready" ? undefined : String(answer.message));
        }
      });
    });
  }

  /** Only sessions of atc can be started. @param {import("vscode").DebugConfiguration} configuration */
  resolve(configuration) {
    if (this.sessions.has(configuration.atcSession)) return configuration;
    this.vscode.window.showErrorMessage("Start the atc debugger from a terminal: atc debugger start <PROBLEM> --sample <N>");
    return undefined;
  }

  /** @param {import("vscode").DebugSession} debugSession */
  describe(debugSession) {
    const id = debugSession.configuration.atcSession;
    const session = this.sessions.get(id);
    if (!session) throw new Error("this debug session was not started by atc");
    session.debugSession = debugSession;
    return new this.vscode.DebugAdapterExecutable(
      this.executable(),
      ["debugger", "adapter-host", "--session", id, "--instance", this.instance],
      { cwd: session.directory },
    );
  }

  /**
   * Reports what the editor asks of the adapter. The program itself is not judged by it.
   * @param {import("vscode").DebugSession} debugSession
   * @returns {import("vscode").DebugAdapterTracker | undefined}
   */
  track(debugSession) {
    const session = this.sessions.get(debugSession.configuration.atcSession);
    if (!session) return undefined;
    let disconnecting = false;
    return {
      onWillReceiveMessage: (message) => {
        if (message.type !== "request") return;
        if (message.command === "restart") {
          session.restarts += 1;
          session.notices.send("restartRequested", { restarts: session.restarts });
        } else if (["disconnect", "terminate"].includes(message.command) && !disconnecting) {
          disconnecting = true;
          session.notices.send("disconnecting");
        }
      },
      onDidSendMessage: (message) => {
        if (message.type === "event" && message.event === "exited") {
          session.notices.send("exited", { restarts: session.restarts, exitCode: message.body?.exitCode ?? 0 });
        }
      },
    };
  }

  /** atc asks with a file, or by being gone together with the session. @param {string} id */
  stopIfAsked(id) {
    const session = this.sessions.get(id);
    if (!session?.debugSession || session.stopping) return;
    if (fs.existsSync(path.join(session.directory, "stop.json")) || !fs.existsSync(session.directory)) {
      session.stopping = true;
      Promise.resolve(this.vscode.debug.stopDebugging(session.debugSession)).catch((error) => this.log(`stop: ${error}`));
    }
  }

  /** @param {string} id */
  ended(id) {
    this.sessions.get(id)?.notices.send("ended");
    this.forget(id);
  }

  /** @param {string} id */
  forget(id) {
    const session = this.sessions.get(id);
    if (session) clearInterval(session.timer);
    this.sessions.delete(id);
  }
}

module.exports = { Receiver };
