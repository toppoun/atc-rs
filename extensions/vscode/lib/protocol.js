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
 * What a file is opened with. Windows has neither flag: there `read` checks what it opened instead.
 */
const OPEN_FLAGS = fs.constants.O_RDONLY | (fs.constants.O_NOFOLLOW ?? 0) | (fs.constants.O_NONBLOCK ?? 0);

/**
 * Something that has the name of a protocol file but is none: a link, a directory or anything
 * else that is no regular file, a file that is too large, or one that is no JSON. Files appear
 * complete and are never replaced, so it never becomes one. Every other error of `read` says only
 * that the file cannot be read now.
 */
class InvalidFile extends Error {}

/**
 * Where atc keeps the state of the debugger on macOS. Must match `paths::debugger_state_location`.
 * On Windows atc names it (`atc debugger state`).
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
 * @typedef {object} State
 * @property {string} editors
 * @property {string} requests
 * @property {string} sessions
 */

/**
 * Opens the state directory on macOS, creating missing private parts of it.
 * @param {{ base: string, components: string[] }} location
 * @returns {State}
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

/**
 * Takes the state directory that atc made and checked on Windows (`atc debugger state`). Node.js
 * can check neither the owner nor the access list of a directory there, and nothing here claims
 * to: that atc did is what makes the directory private. This only refuses a place that is no
 * directory or is a link (Node.js shows a junction as one), also one above it that was put in place
 * since atc named it (E-2), and creates nothing. atc refuses such a session anyway.
 * @param {string} directory
 * @returns {State}
 */
function adoptState(directory) {
  const directoryOf = (/** @type {string} */ place) => {
    const status = fs.lstatSync(place);
    if (!status.isDirectory()) throw new Error(`not a directory of atc: ${place}`);
    return place;
  };
  if (!path.isAbsolute(directory)) throw new Error(`atc named no absolute directory: ${directory}`);
  directoryOf(directory);
  // atc names the directory as it is on disk. Letter case does not make another path on Windows.
  const real = fs.realpathSync.native(directory);
  if (path.relative(real, directory) !== "") {
    throw new Error(`the directory that atc named is ${real} on disk now: ${directory}`);
  }
  return {
    editors: directoryOf(path.join(directory, "editors")),
    requests: directoryOf(path.join(directory, "requests")),
    sessions: directoryOf(path.join(directory, "sessions")),
  };
}

/** @param {unknown} error @returns {string | undefined} */
function codeOf(error) {
  return /** @type {NodeJS.ErrnoException} */ (error)?.code;
}

/** @param {fs.BigIntStats} status @param {string} file */
function checkFile(status, file) {
  if (!status.isFile()) throw new InvalidFile(`not a regular file: ${file}`);
  if (status.size > MAX_FILE_BYTES) throw new InvalidFile(`larger than ${MAX_FILE_BYTES} bytes: ${file}`);
}

/**
 * Reads a published file. `undefined` when there is none. A link is never followed: what has the
 * name is looked at first (`lstat`), and what was opened has to be that same file (`fstat`).
 * Throws `InvalidFile` for what never becomes a protocol file, and the error as it is when the file
 * cannot be read now.
 * @param {string} file
 * @returns {unknown}
 */
function read(file) {
  let named;
  try {
    named = fs.lstatSync(file, { bigint: true });
  } catch (error) {
    if (codeOf(error) === "ENOENT") return undefined;
    throw error;
  }
  checkFile(named, file);
  let descriptor;
  try {
    descriptor = fs.openSync(file, OPEN_FLAGS);
  } catch (error) {
    if (codeOf(error) === "ENOENT") return undefined;
    throw error;
  }
  let text;
  try {
    const opened = fs.fstatSync(descriptor, { bigint: true });
    checkFile(opened, file);
    // Something else took the name in between, which a later look tells apart.
    if (opened.dev !== named.dev || opened.ino !== named.ino) throw new Error(`changed while it was opened: ${file}`);
    const buffer = Buffer.alloc(MAX_FILE_BYTES + 1);
    let length = 0;
    while (length < buffer.length) {
      const count = fs.readSync(descriptor, buffer, length, buffer.length - length, null);
      if (count === 0) break;
      length += count;
    }
    if (length > MAX_FILE_BYTES) throw new InvalidFile(`larger than ${MAX_FILE_BYTES} bytes: ${file}`);
    text = buffer.subarray(0, length).toString("utf8");
  } finally {
    fs.closeSync(descriptor);
  }
  try {
    return JSON.parse(text);
  } catch {
    throw new InvalidFile(`not JSON: ${file}`);
  }
}

/** @param {string} file @param {unknown} value @param {(temporary: string) => void} install */
function write(file, value, install) {
  const temporary = path.join(path.dirname(file), `.${crypto.randomBytes(16).toString("hex")}.tmp`);
  fs.writeFileSync(temporary, JSON.stringify(value), { flag: "wx", mode: 0o600 });
  try {
    install(temporary);
  } finally {
    try {
      fs.rmSync(temporary, { force: true });
    } catch {
      // Whether the file was installed decides, not this: nothing reads a temporary name.
    }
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
      // A number whose name is taken already holds nothing that this window sent. atc reads it in
      // its turn, and passes over what is no notice (Q-3), so this goes under the next free number.
      for (let tries = 0; tries < MAX_PENDING_NOTICES; tries += 1) {
        const sent = publish(path.join(this.directory, `${this.next}.json`), { start, event, ...details });
        this.next += 1;
        if (sent) return;
      }
    } catch {
      // atc removes the directory when the session is over. Nobody is left to be told. Any other
      // error leaves the number to the next notice.
    }
  }
}

module.exports = {
  InvalidFile,
  Notices,
  PROTOCOL,
  SESSION_ID,
  adoptState,
  codeOf,
  openState,
  parseRequest,
  publish,
  read,
  replace,
  stateDirectory,
};
