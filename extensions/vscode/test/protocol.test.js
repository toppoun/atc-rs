"use strict";

const assert = require("node:assert/strict");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const { test } = require("node:test");

const adapters = require("../lib/adapters");
const protocol = require("../lib/protocol");

const ID = "0123456789abcdef0123456789abcdef";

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
    contestDirectory: "/work 日本語/abc",
    source: "/work 日本語/abc/A.cpp",
    sourceSha256: "0".repeat(64),
    ...change,
  };
}

test("the state directory follows XDG_STATE_HOME only when it is absolute", () => {
  const location = (value) => protocol.stateDirectory({ XDG_STATE_HOME: value }, "/home/me").base;
  assert.equal(location("/state"), "/state");
  for (const value of [undefined, "", "state"]) assert.equal(location(value), "/home/me/.local/state");
});

test("state directories are private and open ones are refused", (t) => {
  const base = path.join(temporary(t), "state");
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

test("a published file is complete, private, and never replaced", (t) => {
  const directory = temporary(t);
  const file = path.join(directory, "claim.json");
  assert.equal(protocol.publish(file, { window: 1 }), true);
  assert.equal(protocol.publish(file, { window: 2 }), false);
  assert.deepEqual(protocol.read(file), { window: 1 });
  assert.equal(fs.statSync(file).mode & 0o777, 0o600);
  assert.deepEqual(fs.readdirSync(directory), ["claim.json"]);
});

test("links, directories, and oversized files are not read", (t) => {
  const directory = temporary(t);
  const target = path.join(directory, "target.json");
  fs.writeFileSync(target, "{}");
  fs.symlinkSync(target, path.join(directory, "link.json"));
  fs.writeFileSync(path.join(directory, "large.json"), " ".repeat(65 * 1024));
  fs.writeFileSync(path.join(directory, "broken.json"), "{");
  assert.equal(protocol.read(path.join(directory, "missing.json")), undefined);
  for (const name of ["link.json", "large.json", "broken.json", "."]) {
    assert.throws(() => protocol.read(path.join(directory, name)), undefined, name);
  }
});

test("only complete requests of this version and session are accepted", () => {
  assert.ok(protocol.parseRequest(request(), ID));
  for (const change of [
    { protocol: protocol.PROTOCOL - 1 },
    { protocol: protocol.PROTOCOL + 1 },
    { session: "f".repeat(32) },
    { adapter: 1 },
    { source: undefined },
    { contestDirectory: "abc", source: "abc/A.cpp" },
    { source: "/work 日本語/A.cpp" },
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

test("a configuration launches only the program of the session", () => {
  const place = { sessionDirectory: "/state/s", contestDirectory: "/real/abc", shownDirectory: "/real/abc" };
  const plain = adapters.configuration(request({ contestDirectory: "/real/abc" }), place);
  assert.equal(plain.program, "/state/s/program/main");
  assert.equal(plain.cwd, "/real/abc");
  assert.equal("sourceMap" in plain, false);
  const linked = adapters.configuration(request(), { ...place, shownDirectory: "/link/abc" });
  assert.deepEqual(linked.sourceMap, [["/real/abc", "/link/abc"]]);
  for (const name of ["gdb", "/bin/sh", "constructor", "__proto__"]) assert.equal(adapters.isKnown(name), false);
});

// Both sides name the same files without sharing code.
test("names and versions agree with atc", () => {
  const read = (file) => fs.readFileSync(path.join(__dirname, "../../../src/debugger", file), "utf8");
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
  assert.ok(read("adapter.rs").includes('Self::LldbDap => "lldb-dap"'));
  assert.ok(read("adapter.rs").includes('"ATC_DEBUGGER_HOOK"'));
  assert.ok(read("adapter/lldb_launch.py").includes("def launch(lldb, debugger):"));
  // The field of every notice, and the argument that tells the host which adapter it runs.
  assert.ok(bridge.includes("pub(super) start: EditorStart,"));
  assert.ok(fs.readFileSync(path.join(__dirname, "../../../src/cli.rs"), "utf8").includes("start: std::num::NonZeroU32,"));
  const manifest = require("../package.json");
  assert.ok(read("editor.rs").includes(`"${manifest.publisher}.${manifest.name}"`));
});
