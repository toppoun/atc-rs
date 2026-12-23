// @ts-check
"use strict";

// Launch configurations of the debug adapters. A request names the kind of its adapter and
// this file decides what that means; a request never carries a command or a program. What
// differs between the adapters is here and nowhere else in this extension: the receiver handles
// every Restart and every notice in the same way.

const os = require("node:os");
const path = require("node:path");

/** Runs the launch hook that the adapter host wrote. See `src/debugger/adapter/lldb_launch.py`. */
const LLDB_LAUNCH =
  "script import os, lldb, runpy; runpy.run_path(os.environ['ATC_DEBUGGER_HOOK'])['launch'](lldb, lldb.debugger)";

/**
 * @typedef {object} Place
 * @property {string} session
 * @property {string} sessionDirectory
 * @property {string} contestDirectory The directory that the debug information names.
 * @property {string} shownDirectory The same directory as this window names it.
 */

/**
 * The named pipe of one stream of a session's program. Must match `pipe_name` in
 * `src/debugger/platform/windows/pipe.rs`. It names no generation: GDB reads the arguments once.
 * @param {string} session
 * @param {"out" | "err"} stream
 */
function pipe(session, stream) {
  return `\\\\.\\pipe\\atc-debugger-${session}-${stream}`;
}

/**
 * Where the host of GDB runs, and where this extension runs atc on Windows. Not in the session: a
 * working directory keeps it from being removed, and the host refuses that. Not where atc is
 * either, which it would keep from being replaced. The system's own directory, in which only
 * administrators put programs: Windows looks there first for a program named without a directory.
 * The home directory if the system does not say where that is.
 * @param {NodeJS.ProcessEnv} environment
 */
function systemDirectory(environment = process.env) {
  const root = environment.SystemRoot;
  return root && path.win32.isAbsolute(root) ? path.win32.join(root, "System32") : os.homedir();
}

/**
 * @typedef {object} Adapter
 * @property {(place: Place) => object} configuration What VS Code sends with `launch`.
 * @property {(place: Place) => string} hostDirectory Where `atc debugger adapter-host` runs.
 * @property {(place: Place) => string | undefined} [problem] Why this window cannot run the session.
 * @property {boolean} [replacedByRestart] A Restart ends the adapter and starts another one
 *   (`Restarts::NewAdapter` in `src/debugger/adapter.rs`), rather than the adapter restarting the
 *   program itself.
 * @property {"disconnect" | "terminate"} stopsWith What VS Code asks of it first when the user stops
 *   the session. Another first request is not known to be a Stop.
 */

/** @type {Record<string, Adapter>} */
const ADAPTERS = {
  // `program/main` is what `src/debugger/prepare/cpp.rs` builds.
  "lldb-dap": {
    configuration: ({ sessionDirectory, contestDirectory, shownDirectory }) => ({
      program: path.join(sessionDirectory, "program", "main"),
      launchCommands: [LLDB_LAUNCH],
      // The window may have opened the contest through a link or with other letter case.
      ...(shownDirectory === contestDirectory ? {} : { sourceMap: [[contestDirectory, shownDirectory]] }),
    }),
    hostDirectory: ({ sessionDirectory }) => sessionDirectory,
    stopsWith: "disconnect",
  },
  // GDB's own debug adapter, on Windows (`src/debugger/adapter/gdb.rs`, DBG1_WINDOWS_SPEC.md 5.2).
  gdb: {
    configuration: ({ session, sessionDirectory }) => ({
      // `program\main.exe` is what `src/debugger/prepare/cpp.rs` builds there.
      program: path.win32.join(sessionDirectory, "program", "main.exe"),
      // One string, as GDB's adapter takes it: the input of the session, and the pipes of atc for
      // the output. No `env`: GDB would clear the environment of the program first, and with it the
      // `PATH` that the host set for the C++ runtime. No `sourceMap`: GDB's adapter has none, so a
      // window has to show the contest where it is (`problem`).
      args: `< "${path.win32.join(sessionDirectory, "input")}" > ${pipe(session, "out")} 2> ${pipe(session, "err")}`,
    }),
    hostDirectory: () => systemDirectory(),
    replacedByRestart: true,
    // VS Code also closes it with a bare `disconnect` (DBG1_WINDOWS_SPEC.md 18.9).
    stopsWith: "terminate",
    problem: ({ contestDirectory, shownDirectory }) =>
      // Letter case does not make another path on Windows.
      path.win32.relative(shownDirectory, contestDirectory) === ""
        ? undefined
        : `this VS Code window shows the contest as ${shownDirectory}, which is ${contestDirectory} on disk ` +
          "(through a link, a junction, or a substituted drive), and GDB cannot map the paths of breakpoints; " +
          `open ${contestDirectory} itself in VS Code`,
  },
};

/** @param {string} adapter */
function isKnown(adapter) {
  return Object.hasOwn(ADAPTERS, adapter);
}

/** Whether a Restart replaces the adapter (`replacedByRestart`). @param {string} adapter */
function isReplacedByRestart(adapter) {
  return ADAPTERS[adapter]?.replacedByRestart === true;
}

/**
 * Whether `command`, as the first request that ends the adapter, is what a Stop of the user sends.
 * @param {string} adapter @param {string} command
 */
function isStop(adapter, command) {
  return ADAPTERS[adapter]?.stopsWith === command;
}

/**
 * Why this window cannot run the request with its adapter, if it cannot.
 * @param {import("./protocol").Request} request
 * @param {Place} place
 */
function problemOf(request, place) {
  return ADAPTERS[request.adapter].problem?.(place);
}

/**
 * @param {import("./protocol").Request} request
 * @param {Place} place
 */
function configuration(request, place) {
  return {
    type: "atc",
    request: "launch",
    name: request.name,
    cwd: request.contestDirectory,
    // The output goes to atc, so the console has nothing to show.
    internalConsoleOptions: "neverOpen",
    ...ADAPTERS[request.adapter].configuration(place),
    atcSession: request.session,
  };
}

/**
 * @param {string} adapter
 * @param {Place} place
 */
function hostDirectory(adapter, place) {
  return ADAPTERS[adapter].hostDirectory(place);
}

module.exports = { configuration, hostDirectory, isKnown, isReplacedByRestart, isStop, pipe, problemOf, systemDirectory };
