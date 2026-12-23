"use strict";

const assert = require("node:assert/strict");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const { test } = require("node:test");

const adapters = require("../lib/adapters");
const protocol = require("../lib/protocol");
const { unreadable } = require("../test-support/editor");

const ID = "0123456789abcdef0123456789abcdef";
const WINDOWS = process.platform === "win32";
/** An absolute directory of this system that nothing has. */
const WORK = WINDOWS ? "C:\\work 日本語" : "/work 日本語";

function temporary(t) {
  const directory = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "atc-extension-")));
  t.after(() => fs.rmSync(directory, { recursive: true, force: true }));
  return directory;
}

function request(change = {}) {
  return {
    protocol: protocol.PROTOCOL,
    session: ID,
    name: "atc: A.cpp (Sample 1)",
    language: "cpp",
    adapter: "lldb-dap",
    contestDirectory: path.join(WORK, "abc"),
    source: path.join(WORK, "abc", "A.cpp"),
    sourceSha256: "0".repeat(64),
    ...change,
  };
}

/** A link at `link` to the directory `target`: a junction on Windows, as users make them. */
function linkDirectory(target, link) {
  fs.symlinkSync(target, link, WINDOWS ? "junction" : undefined);
}

test("the state directory follows XDG_STATE_HOME only when it is absolute", () => {
  // Where the extension looks on macOS. On Windows atc names it.
  const home = path.join(WORK, "home");
  const location = (value) => protocol.stateDirectory({ XDG_STATE_HOME: value }, home).base;
  const absolute = path.join(WORK, "state");
  assert.equal(location(absolute), absolute);
  for (const value of [undefined, "", "state"]) assert.equal(location(value), path.join(home, ".local", "state"));
});

// On macOS the extension makes the state directory and checks its mode and owner. On Windows atc
// makes it and checks its owner and access list, which Node.js cannot: the extension asks atc for
// it, takes it as it is, and refuses only links (`receiver.openStateFor`).
test("the state directory is private, and open ones and links are refused", (t) => {
  const base = path.join(temporary(t), "state");
  if (WINDOWS) {
    const directory = path.join(base, "atc", "debugger");
    for (const name of ["editors", "requests", "sessions"]) fs.mkdirSync(path.join(directory, name), { recursive: true });
    const state = protocol.adoptState(directory);
    fs.rmSync(state.requests, { recursive: true });
    linkDirectory(state.sessions, state.requests);
    assert.throws(() => protocol.adoptState(directory), /not a directory of atc/);
    return;
  }
  const location = { base, components: ["atc", "debugger"] };
  const state = protocol.openState(location);
  assert.equal(fs.statSync(state.requests).mode & 0o777, 0o700);
  protocol.openState(location);
  fs.chmodSync(state.requests, 0o755);
  assert.throws(() => protocol.openState(location), /not a private directory/);
  fs.rmSync(state.requests, { recursive: true });
  fs.symlinkSync(state.sessions, state.requests);
  assert.throws(() => protocol.openState(location), /not a private directory/);
});

// What atc made on Windows is taken, never made or changed, and a link in it is refused. Node.js
// cannot check owners and access lists there, so nothing here claims that it did.
test("a state directory that atc names is taken as it is, without links", (t) => {
  const root = temporary(t);
  const directory = path.join(root, "atc", "debugger");
  for (const name of ["editors", "requests", "sessions"]) fs.mkdirSync(path.join(directory, name), { recursive: true });
  assert.deepEqual(protocol.adoptState(directory), {
    editors: path.join(directory, "editors"),
    requests: path.join(directory, "requests"),
    sessions: path.join(directory, "sessions"),
  });
  assert.throws(() => protocol.adoptState(path.join(root, "missing")), /ENOENT/);
  assert.throws(() => protocol.adoptState("atc"), /no absolute directory/);
  // A link in place of the directory or of one in it.
  const elsewhere = path.join(root, "elsewhere");
  fs.mkdirSync(elsewhere);
  fs.renameSync(path.join(directory, "sessions"), path.join(elsewhere, "sessions"));
  linkDirectory(path.join(elsewhere, "sessions"), path.join(directory, "sessions"));
  assert.throws(() => protocol.adoptState(directory), /not a directory of atc/);
  linkDirectory(directory, path.join(root, "link"));
  assert.throws(() => protocol.adoptState(path.join(root, "link")), /not a directory of atc/);
  // Nothing was made.
  assert.deepEqual(fs.readdirSync(root).sort(), ["atc", "elsewhere", "link"]);
});

test("a published file is complete and never replaced", (t) => {
  const directory = temporary(t);
  const file = path.join(directory, "claim.json");
  assert.equal(protocol.publish(file, { window: 1 }), true);
  assert.equal(protocol.publish(file, { window: 2 }), false);
  assert.deepEqual(protocol.read(file), { window: 1 });
  // On Windows the directory gives the access, as atc set it.
  if (!WINDOWS) assert.equal(fs.statSync(file).mode & 0o777, 0o600);
  assert.deepEqual(fs.readdirSync(directory), ["claim.json"]);
});

test("links, directories, and oversized or broken files are not read, and never become files", (t) => {
  const directory = temporary(t);
  const target = path.join(directory, "target.json");
  fs.writeFileSync(target, '{"window": 1}');
  fs.symlinkSync(target, path.join(directory, "link.json"));
  linkDirectory(directory, path.join(directory, "directory link.json"));
  fs.mkdirSync(path.join(directory, "directory.json"));
  fs.writeFileSync(path.join(directory, "large.json"), " ".repeat(65 * 1024));
  fs.writeFileSync(path.join(directory, "broken.json"), "{");
  assert.equal(protocol.read(path.join(directory, "missing.json")), undefined);
  for (const name of ["link.json", "directory link.json", "directory.json", "large.json", "broken.json", "."]) {
    assert.throws(() => protocol.read(path.join(directory, name)), protocol.InvalidFile, name);
  }
  assert.deepEqual(protocol.read(target), { window: 1 });
});

test("a file that cannot be read now is not taken for an invalid one", async (t) => {
  const file = path.join(temporary(t), "notice.json");
  fs.writeFileSync(file, '{"window": 1}');
  const readable = await unreadable(file);
  try {
    assert.throws(
      () => protocol.read(file),
      (error) => !(error instanceof protocol.InvalidFile) && ["EACCES", "EBUSY", "EPERM"].includes(protocol.codeOf(error)),
    );
  } finally {
    await readable();
  }
  assert.deepEqual(protocol.read(file), { window: 1 });
});

test("only complete requests of this version and session are accepted", () => {
  assert.ok(protocol.parseRequest(request(), ID));
  for (const change of [
    { protocol: protocol.PROTOCOL - 1 },
    { protocol: protocol.PROTOCOL + 1 },
    { session: "f".repeat(32) },
    { adapter: 1 },
    { source: undefined },
    { contestDirectory: "abc", source: path.join("abc", "A.cpp") },
    { source: path.join(WORK, "A.cpp") },
  ]) {
    assert.equal(protocol.parseRequest(request(change), ID), undefined, JSON.stringify(change));
  }
  for (const value of [null, 1, "x", []]) assert.equal(protocol.parseRequest(value, ID), undefined);
});

test("notices are numbered and stop when nobody reads them", (t) => {
  const directory = temporary(t);
  const status = path.join(directory, "status");
  const notices = new protocol.Notices(directory);
  notices.send(1, "ended"); // The session is already gone.
  fs.mkdirSync(status);
  for (let count = 0; count < 100; count += 1) notices.send(1, "exited", { restarts: 0, exitCode: count });
  assert.equal(fs.readdirSync(status).length, 64);
  assert.deepEqual(protocol.read(path.join(status, "1.json")), { start: 1, event: "exited", restarts: 0, exitCode: 0 });
  // Once they are read, numbering continues without a gap.
  for (const name of fs.readdirSync(status)) fs.rmSync(path.join(status, name));
  notices.send(2, "ended");
  assert.deepEqual(fs.readdirSync(status), ["65.json"]);
  assert.deepEqual(protocol.read(path.join(status, "65.json")), { start: 2, event: "ended" });
});

// Q-3 of DBG1_WC4_REVIEW_R1.md: what has the name of the next notice is nothing that this window
// sent. atc passes over what is no notice, so the notice goes under the next free number and is read
// in its turn; it is not lost behind the other entry.
test("a notice goes under the next free number when its name is taken", (t) => {
  const directory = temporary(t);
  const status = path.join(directory, "status");
  fs.mkdirSync(status);
  const notices = new protocol.Notices(directory);
  fs.mkdirSync(path.join(status, "1.json"));
  fs.writeFileSync(path.join(directory, "target.json"), '{"start": 1, "event": "disconnecting"}');
  fs.symlinkSync(path.join(directory, "target.json"), path.join(status, "2.json"));
  notices.send(1, "exited", { restarts: 0, exitCode: 3 });
  notices.send(1, "ended");
  assert.deepEqual(fs.readdirSync(status).sort(), ["1.json", "2.json", "3.json", "4.json"]);
  assert.deepEqual(protocol.read(path.join(status, "3.json")), { start: 1, event: "exited", restarts: 0, exitCode: 3 });
  assert.deepEqual(protocol.read(path.join(status, "4.json")), { start: 1, event: "ended" });
  // What the link names is untouched.
  assert.deepEqual(protocol.read(path.join(directory, "target.json")), { start: 1, event: "disconnecting" });
  // A notice that cannot be written keeps its number for the next one.
  fs.rmSync(status, { recursive: true });
  notices.send(1, "ended");
  fs.mkdirSync(status);
  notices.send(2, "ended");
  assert.deepEqual(fs.readdirSync(status), ["5.json"]);
});

test("a configuration launches only the program of the session", () => {
  const sessionDirectory = path.join(WORK, "state", "s");
  const contestDirectory = path.join(WORK, "real", "abc");
  const place = { session: ID, sessionDirectory, contestDirectory, shownDirectory: contestDirectory };
  const plain = adapters.configuration(request({ contestDirectory }), place);
  assert.equal(plain.program, path.join(sessionDirectory, "program", "main"));
  assert.equal(plain.cwd, contestDirectory);
  assert.equal("sourceMap" in plain, false);
  const shownDirectory = path.join(WORK, "link", "abc");
  const linked = adapters.configuration(request({ contestDirectory }), { ...place, shownDirectory });
  assert.deepEqual(linked.sourceMap, [[contestDirectory, shownDirectory]]);
  assert.equal(adapters.problemOf(request(), { ...place, shownDirectory }), undefined);
  // The host of LLDB runs in the session, as it always did on macOS.
  assert.equal(adapters.hostDirectory("lldb-dap", place), sessionDirectory);
  for (const name of ["/bin/sh", "constructor", "__proto__", "GDB", "lldb", "gdb.exe"]) {
    assert.equal(adapters.isKnown(name), false, name);
  }
  assert.ok(adapters.isKnown("gdb"));
});

// GDB's adapter on Windows (DBG1_WINDOWS_SPEC.md 5.2, 16.14; DBG1_WD_REVIEW_R1.md 9): `main.exe`,
// the arguments as one string with the input and the pipes, the contest as the program's working
// directory, and neither `env` nor `sourceMap`. Windows paths on every system.
test("GDB launches main.exe with the input and the pipes of the session, and nothing else", () => {
  const sessionDirectory = "C:\\Users\\me\\AppData\\Local\\atc\\debugger\\sessions\\" + ID;
  const contestDirectory = "C:\\work\\abc";
  const place = { session: ID, sessionDirectory, contestDirectory, shownDirectory: "c:\\Work\\ABC" };
  const configuration = adapters.configuration(
    request({ adapter: "gdb", contestDirectory, source: `${contestDirectory}\\A.cpp` }),
    place,
  );
  assert.deepEqual(configuration, {
    type: "atc",
    request: "launch",
    name: "atc: A.cpp (Sample 1)",
    cwd: contestDirectory,
    internalConsoleOptions: "neverOpen",
    program: `${sessionDirectory}\\program\\main.exe`,
    args: `< "${sessionDirectory}\\input" > \\\\.\\pipe\\atc-debugger-${ID}-out 2> \\\\.\\pipe\\atc-debugger-${ID}-err`,
    atcSession: ID,
  });
  assert.equal("env" in configuration, false);
  // Its host runs outside the session.
  const host = adapters.hostDirectory("gdb", place);
  assert.ok(path.isAbsolute(host));
  assert.ok(!host.toLowerCase().includes(sessionDirectory.toLowerCase()), host);
  assert.equal(
    adapters.systemDirectory({ SystemRoot: "C:\\Windows" }),
    "C:\\Windows\\System32",
  );
  assert.equal(adapters.systemDirectory({ SystemRoot: "Windows" }), os.homedir());
  assert.equal(adapters.systemDirectory({}), os.homedir());
});

// GDB maps no paths, so a window may show the contest in another letter case, but not through a
// link, a junction, or a substituted drive (DBG1_WINDOWS_SPEC.md 7.1, 7.2).
test("GDB takes a window that shows the contest where it is on disk", () => {
  const contestDirectory = "C:\\work\\abc";
  const place = (shownDirectory) => ({ session: ID, sessionDirectory: "C:\\s", contestDirectory, shownDirectory });
  const gdb = request({ adapter: "gdb", contestDirectory, source: `${contestDirectory}\\A.cpp` });
  for (const shown of ["C:\\work\\abc", "c:\\WORK\\abc", "C:\\work\\abc\\"]) {
    assert.equal(adapters.problemOf(gdb, place(shown)), undefined, shown);
  }
  for (const shown of ["S:\\abc", "C:\\link\\abc", "C:\\work\\abc\\inner", "C:\\work\\ab"]) {
    const problem = adapters.problemOf(gdb, place(shown));
    assert.ok(problem?.includes(`open ${contestDirectory} itself`), `${shown}: ${problem}`);
  }
});

// Both sides name the same files without sharing code.
test("names and versions agree with atc", () => {
  // Line ends depend on how the files were checked out.
  const text = (file) => fs.readFileSync(file, "utf8").replace(/\r\n/g, "\n");
  const read = (file) => text(path.join(__dirname, "../../../src/debugger", file));
  const bridge = read("bridge.rs");
  for (const declaration of [
    `PROTOCOL: u32 = ${protocol.PROTOCOL};`,
    "MAX_PENDING_STATUS: u32 = 64;",
    'CLAIM: &str = "claim.json";',
    'STOP: &str = "stop.json";',
  ]) {
    assert.ok(bridge.includes(declaration), declaration);
  }
  assert.ok(read("prepare/cpp.rs").includes('PROGRAM: &str = "main";'));
  assert.ok(read("prepare/cpp.rs").includes('PROGRAM: &str = "main.exe";'));
  assert.ok(read("store.rs").includes('INPUT: &str = "input";'));
  assert.ok(read("adapter.rs").includes('Self::LldbDap => "lldb-dap"'));
  assert.ok(read("adapter.rs").includes('Self::Gdb => "gdb"'));
  assert.ok(read("adapter.rs").includes('"ATC_DEBUGGER_HOOK"'));
  assert.ok(read("adapter/lldb_launch.py").includes("def launch(lldb, debugger):"));
  assert.ok(read("platform/windows/pipe.rs").includes('format!(r"\\\\.\\pipe\\atc-debugger-{session}-{stream}")'));
  assert.equal(adapters.pipe(ID, "out"), `\\\\.\\pipe\\atc-debugger-${ID}-out`);
  // The field of every notice, and the argument that tells the host which adapter it runs.
  assert.ok(bridge.includes("pub(super) start: EditorStart,"));
  // The mark of a notice that can mean nothing else.
  assert.ok(bridge.includes("pub(super) certain: bool,"));
  const cli = text(path.join(__dirname, "../../../src/cli.rs"));
  assert.ok(cli.includes("start: std::num::NonZeroU32,"));
  // The command that names the state directory on Windows, and its answer.
  assert.ok(cli.includes("    State,\n"));
  const owner = read("owner.rs");
  assert.ok(owner.includes("enum State {\n    Ready {\n        protocol: u32,\n        directory: std::path::PathBuf,"));
  const manifest = require("../package.json");
  assert.ok(read("editor.rs").includes(`"${manifest.publisher}.${manifest.name}"`));
});
