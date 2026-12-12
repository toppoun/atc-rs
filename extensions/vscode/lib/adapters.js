// @ts-check
"use strict";

// Launch configurations of the debug adapters. A request names the kind of its adapter and
// this file decides what that means; a request never carries a command or a program.

const path = require("node:path");

/** Runs the launch hook that the adapter host wrote. See `src/debugger/adapter/lldb_launch.py`. */
const LLDB_LAUNCH =
  "script import os, lldb, runpy; runpy.run_path(os.environ['ATC_DEBUGGER_HOOK'])['launch'](lldb, lldb.debugger)";

/**
 * @typedef {object} Place
 * @property {string} sessionDirectory
 * @property {string} contestDirectory The directory that the debug information names.
 * @property {string} shownDirectory The same directory as this window names it.
 */

/** @type {Record<string, (place: Place) => object>} */
const ADAPTERS = {
  // `program/main` is what `src/debugger/prepare/cpp.rs` builds.
  "lldb-dap": ({ sessionDirectory, contestDirectory, shownDirectory }) => ({
    program: path.join(sessionDirectory, "program", "main"),
    launchCommands: [LLDB_LAUNCH],
    // The window may have opened the contest through a link or with other letter case.
    ...(shownDirectory === contestDirectory ? {} : { sourceMap: [[contestDirectory, shownDirectory]] }),
  }),
};

/** @param {string} adapter */
function isKnown(adapter) {
  return Object.hasOwn(ADAPTERS, adapter);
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
    ...ADAPTERS[request.adapter](place),
    atcSession: request.session,
  };
}

module.exports = { configuration, isKnown };
