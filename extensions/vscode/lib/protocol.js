// @ts-check
"use strict";

// The files that atc and this extension exchange. The formats and their version are defined
// in `src/debugger/bridge.rs`; `test/protocol.test.js` checks the names used here.

const crypto = require("node:crypto");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");

const PROTOCOL = 2;

/** Longest file that is read. */
const MAX_FILE_BYTES = 64 * 1024;

/** Notices that may wait unread. Beyond it they are dropped: atc has stopped reading. */
const MAX_PENDING_NOTICES = 64;

const SESSION_ID = /^[0-9a-f]{32}$/;

/**
 * Where atc keeps the state of the debugger. Must match `paths::debugger_state_location`.
 * @param {NodeJS.ProcessEnv} environment
 * @param {string} home
 */
function stateDirectory(environment = process.env, home = os.homedir()) {
  const configured = environment.XDG_STATE_HOME;
  const base = configured && path.isAbsolute(configured) ? configured : path.join(home, ".local", "state");
  return { base, components: ["atc", "debugger"] };
}

/** @param {string} directory @param {boolean} isPrivate */
function checkDirectory(directory, isPrivate) {
  const status = fs.lstatSync(directory);
  const forbidden = isPrivate ? 0o077 : 0o022;
  if (!status.isDirectory() || status.uid !== process.getuid?.() || (status.mode & forbidden) !== 0) {
    throw new Error(`not a private directory: ${directory}`);
  }
}

/**
 * Opens the state directory, creating missing private parts of it.
 * @param {{ base: string, components: string[] }} location
 */
function openState({ base, components }) {
  fs.mkdirSync(base, { recursive: true });
  let directory = base;
  const ensure = (/** @type {string} */ child, /** @type {boolean} */ isPrivate) => {
    try {
      fs.mkdirSync(child, { mode: 0o700 });
    } catch (error) {
      if (codeOf(error) !== "EEXIST") throw error;
    }
    checkDirectory(child, isPrivate);
    return child;
  };
  // `atc` also holds files of other features; only its type and owner matter here.
  components.forEach((name, depth) => {
    directory = ensure(path.join(directory, name), depth > 0);
  });
  return {
    editors: ensure(path.join(directory, "editors"), true),
    requests: ensure(path.join(directory, "requests"), true),
    sessions: ensure(path.join(directory, "sessions"), true),
  };
}

/** @param {unknown} error @returns {string | undefined} */
function codeOf(error) {
  return /** @type {NodeJS.ErrnoException} */ (error)?.code;
}

/**
 * Reads a published file. `undefined` when there is none.
 * @param {string} file
 * @returns {unknown}
 */
function read(file) {
  let descriptor;
  try {
    descriptor = fs.openSync(file, fs.constants.O_RDONLY | fs.constants.O_NOFOLLOW | fs.constants.O_NONBLOCK);
  } catch (error) {
    if (codeOf(error) === "ENOENT") return undefined;
    throw error;
  }
  try {
    const status = fs.fstatSync(descriptor);
    if (!status.isFile() || status.size > MAX_FILE_BYTES) throw new Error(`not a protocol file: ${file}`);
    return JSON.parse(fs.readFileSync(descriptor, "utf8"));
  } finally {
    fs.closeSync(descriptor);
  }
}

/** @param {string} file @param {unknown} value @param {(temporary: string) => void} install */
function write(file, value, install) {
  const temporary = path.join(path.dirname(file), `.${crypto.randomBytes(16).toString("hex")}.tmp`);
  fs.writeFileSync(temporary, JSON.stringify(value), { flag: "wx", mode: 0o600 });
  try {
    install(temporary);
  } finally {
    fs.rmSync(temporary, { force: true });
  }
}

/**
 * Publishes a complete file under an unused name. Returns whether the name was unused.
 * @param {string} file @param {unknown} value
 */
function publish(file, value) {
  try {
    write(file, value, (temporary) => fs.linkSync(temporary, file));
    return true;
  } catch (error) {
    if (codeOf(error) === "EEXIST") return false;
    throw error;
  }
}

/** Replaces a file that only this extension writes. @param {string} file @param {unknown} value */
function replace(file, value) {
  write(file, value, (temporary) => fs.renameSync(temporary, file));
}

/**
 * @typedef {object} Request
 * @property {string} session
 * @property {string} name
 * @property {string} language
 * @property {string} adapter
 * @property {string} contestDirectory
 * @property {string} source
 */

/**
 * Checks the shape of a request. atc checks its meaning (`atc debugger check`).
 * @param {unknown} value
 * @param {string} session
 * @returns {Request | undefined}
 */
function parseRequest(value, session) {
  const request = /** @type {Record<string, unknown>} */ (value);
  if (typeof request !== "object" || request === null || request.protocol !== PROTOCOL) return undefined;
  const fields = ["session", "name", "language", "adapter", "contestDirectory", "source"];
  if (!fields.every((field) => typeof request[field] === "string")) return undefined;
  const { contestDirectory, source } = /** @type {Record<string, string>} */ (request);
  if (request.session !== session || !SESSION_ID.test(session)) return undefined;
  if (!path.isAbsolute(contestDirectory) || path.dirname(source) !== contestDirectory) return undefined;
  return /** @type {Request} */ (/** @type {unknown} */ (request));
}

/** Tells atc what happened in one debug session, in order. */
class Notices {
  /** @param {string} sessionDirectory */
  constructor(sessionDirectory) {
    this.directory = path.join(sessionDirectory, "status");
    this.next = 1;
  }

  /**
   * @param {number} start The adapter that this is about: how many this window had started for the
   *   session when it saw what it reports, 0 before the first one.
   * @param {string} event
   * @param {object} [details]
   */
  send(start, event, details = {}) {
    try {
      const pending = fs.readdirSync(this.directory).length;
      if (pending >= MAX_PENDING_NOTICES) return;
      if (publish(path.join(this.directory, `${this.next}.json`), { start, event, ...details })) this.next += 1;
    } catch {
      // atc removes the directory when the session is over. Nobody is left to be told.
    }
  }
}

module.exports = { Notices, PROTOCOL, SESSION_ID, codeOf, openState, parseRequest, publish, read, replace, stateDirectory };
