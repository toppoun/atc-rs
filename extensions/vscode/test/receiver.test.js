"use strict";

const assert = require("node:assert/strict");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const { test } = require("node:test");

const protocol = require("../lib/protocol");
const { Receiver } = require("../lib/receiver");

const ID = "0123456789abcdef0123456789abcdef";
const LIMIT = 10000;

async function until(what, poll) {
  const deadline = Date.now() + LIMIT;
  for (;;) {
    const value = poll();
    if (value) return value;
    if (Date.now() > deadline) throw new Error(`timed out waiting for ${what}`);
    await new Promise((resolve) => setTimeout(resolve, 10));
  }
}

/** The parts of the VS Code API that the extension uses. */
class FakeEditor {
  constructor(folders, executable) {
    this.started = [];
    this.stopped = [];
    this.errors = [];
    this.startResult = true;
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
      window: { showErrorMessage: (message) => this.errors.push(message) },
      workspace: {
        workspaceFolders: folders.map((fsPath) => ({ uri: { scheme: "file", fsPath } })),
        textDocuments: [],
        getConfiguration: () => ({ get: () => executable }),
        onDidChangeWorkspaceFolders: (listener) => ((this.foldersChanged = listener), disposable),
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
}

function setUp(t, { answer = { protocol: 2, status: "ready" }, folder = (contest) => contest, restartLimit } = {}) {
  const root = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "atc-extension-")));
  const location = { base: path.join(root, "state"), components: ["atc", "debugger"] };
  const state = protocol.openState(location);
  const contest = path.join(root, "work 日本語", "abc");
  fs.mkdirSync(contest, { recursive: true });
  const executable = path.join(root, "atc");
  fs.writeFileSync(path.join(root, "answer"), typeof answer === "string" ? answer : JSON.stringify(answer));
  fs.writeFileSync(executable, `#!/bin/sh\necho "$@" >> '${root}/calls'\ncat '${root}/answer'\n`, { mode: 0o700 });
  const windows = [];
  const open = (folders = [folder(contest)], command = executable) => {
    const editor = new FakeEditor(folders, command);
    const receiver = new Receiver(editor.vscode, { version: "0.0.1", location, restartLimit });
    receiver.start();
    windows.push(receiver);
    return Object.assign(editor, { receiver });
  };
  t.after(() => {
    for (const window of windows) window.dispose();
    fs.rmSync(root, { recursive: true, force: true });
  });
  const directory = path.join(state.sessions, ID);
  const request = (change = {}) => {
    for (const name of ["replies", "status"]) fs.mkdirSync(path.join(directory, name), { recursive: true });
    protocol.publish(path.join(state.requests, `${ID}.json`), {
      protocol: 2,
      session: ID,
      name: "atc: A.cpp (Sample 1)",
      language: "cpp",
      adapter: "lldb-dap",
      contestDirectory: contest,
      source: path.join(contest, "A.cpp"),
      sourceSha256: "0".repeat(64),
      ...change,
    });
  };
  const notices = () =>
    fs
      .readdirSync(path.join(directory, "status"))
      .sort((left, right) => parseInt(left) - parseInt(right))
      .map((name) => protocol.read(path.join(directory, "status", name)));
  const replies = () =>
    fs.readdirSync(path.join(directory, "replies")).map((name) => protocol.read(path.join(directory, "replies", name)).message);
  return { root, state, contest, directory, open, request, notices, replies };
}

test("a request is claimed, started, reported, and stopped", async (t) => {
  const place = setUp(t);
  const editor = place.open();
  place.request();
  const { configuration, options } = await until("the debug session", () => editor.started[0]);
  assert.deepEqual(protocol.read(path.join(place.directory, "claim.json")), {
    session: ID,
    instance: editor.receiver.instance,
  });
  assert.equal(fs.readFileSync(path.join(place.root, "calls"), "utf8"), `debugger check --session ${ID}\n`);
  assert.deepEqual(options, { suppressSaveBeforeStart: true });
  assert.equal(editor.provider.resolveDebugConfiguration(undefined, configuration), configuration);

  const session = { configuration };
  const adapter = editor.factory.createDebugAdapterDescriptor(session);
  assert.deepEqual(adapter.args, [
    "debugger",
    "adapter-host",
    "--session",
    ID,
    "--instance",
    editor.receiver.instance,
    "--start",
    "1",
  ]);
  const tracker = editor.trackers.createDebugAdapterTracker(session);
  tracker.onWillReceiveMessage({ type: "request", command: "launch" });
  tracker.onWillReceiveMessage({ type: "request", command: "restart" });
  tracker.onDidSendMessage({ type: "event", event: "stopped", body: {} });
  tracker.onDidSendMessage({ type: "event", event: "exited", body: { exitCode: 3 } });
  tracker.onWillReceiveMessage({ type: "request", command: "terminate" });
  tracker.onWillReceiveMessage({ type: "request", command: "disconnect" });

  assert.deepEqual(editor.stopped, []);
  protocol.publish(path.join(place.directory, "stop.json"), {});
  await until("the stop", () => editor.stopped.length > 0);
  assert.deepEqual(editor.stopped, [session]);
  editor.terminated(session);
  assert.deepEqual(place.notices(), [
    { start: 1, event: "restartRequested", restarts: 1 },
    { start: 1, event: "exited", restarts: 1, exitCode: 3 },
    { start: 1, event: "disconnecting" },
    { start: 1, event: "ended" },
  ]);
  assert.throws(() => editor.factory.createDebugAdapterDescriptor(session), /not started by atc/);
});

test("only a window that shows the contest reacts, and only one of them", async (t) => {
  const place = setUp(t);
  const other = path.join(place.root, "work 日本語", "ab");
  fs.mkdirSync(other);
  const outside = place.open([other]);
  const windows = [place.open(), place.open([path.dirname(place.contest)])];
  place.request();
  await until("a debug session", () => windows.some((window) => window.started.length > 0));
  await new Promise((resolve) => setTimeout(resolve, 300));
  assert.equal(windows.flatMap((window) => window.started).length, 1);
  assert.deepEqual(outside.started, []);
  assert.deepEqual(place.replies(), []);
});

test("a request is found after the window opens the folder", async (t) => {
  const place = setUp(t);
  const editor = place.open([]);
  place.request();
  await new Promise((resolve) => setTimeout(resolve, 100));
  editor.vscode.workspace.workspaceFolders = [{ uri: { scheme: "file", fsPath: place.contest } }];
  editor.foldersChanged();
  await until("the debug session", () => editor.started.length > 0);
  const registration = protocol.read(path.join(place.state.editors, `${editor.receiver.instance}.json`));
  assert.deepEqual(registration.workspaceFolders, [place.contest]);
});

test("a folder that was opened through a link is mapped", async (t) => {
  const place = setUp(t);
  const link = path.join(place.root, "link");
  fs.symlinkSync(path.dirname(place.contest), link);
  const editor = place.open([link]);
  place.request();
  const { configuration } = await until("the debug session", () => editor.started[0]);
  assert.deepEqual(configuration.sourceMap, [[place.contest, path.join(link, "abc")]]);
});

for (const [name, options, change, expected] of [
  ["an owner that is gone", { answer: { protocol: 2, status: "rejected", message: "has ended" } }, {}, /has ended/],
  [
    "a source that was saved after the build",
    { answer: { protocol: 2, status: "rejected", message: "A.cpp was changed after it was built" } },
    {},
    /A\.cpp was changed after it was built/,
  ],
  ["another version of atc", { answer: { protocol: 1, status: "ready" } }, {}, /does not match/],
  ["an atc without a debugger", { answer: "error: unrecognized subcommand" }, {}, /does not match/],
  ["an unknown adapter", {}, { adapter: "gdb" }, /does not know the debug adapter "gdb"/],
]) {
  test(`${name} is refused with the reason`, async (t) => {
    const place = setUp(t, options);
    const editor = place.open();
    place.request(change);
    await until("the reply", () => place.replies().length > 0);
    assert.match(place.replies()[0], expected);
    assert.deepEqual(editor.started, []);
    assert.equal(fs.existsSync(path.join(place.directory, "claim.json")), false);
  });
}

test("a missing atc and unsaved changes are refused with the reason", async (t) => {
  const place = setUp(t);
  const missing = place.open(undefined, path.join(place.root, "missing"));
  place.request();
  await until("the reply", () => place.replies().length > 0);
  assert.match(place.replies()[0], /atc\.executablePath/);
  missing.receiver.dispose();

  const editor = place.open([]);
  editor.vscode.workspace.textDocuments.push({ isDirty: true, uri: { fsPath: path.join(place.contest, "A.cpp") } });
  editor.vscode.workspace.workspaceFolders = [{ uri: { scheme: "file", fsPath: place.contest } }];
  editor.foldersChanged();
  await until("the second reply", () => place.replies().some((reply) => /unsaved changes/.test(reply)));
});

test("a session that VS Code does not start is reported", async (t) => {
  const place = setUp(t);
  const editor = place.open();
  editor.startResult = false;
  place.request();
  await until("the notice", () => place.notices().length > 0);
  // No adapter was started.
  assert.deepEqual(place.notices()[0], { start: 0, event: "startFailed", message: "VS Code did not start the debug session" });
  assert.equal(editor.receiver.sessions.size, 0);
});

test("a session whose files disappeared is stopped", async (t) => {
  const place = setUp(t);
  const editor = place.open();
  place.request();
  const { configuration } = await until("the debug session", () => editor.started[0]);
  editor.factory.createDebugAdapterDescriptor({ configuration });
  fs.rmSync(place.directory, { recursive: true });
  await until("the stop", () => editor.stopped.length === 1);
});

/** A started session whose first adapter runs. */
async function running(place, editor) {
  place.request();
  const { configuration } = await until("the debug session", () => editor.started[0]);
  const session = { configuration };
  editor.factory.createDebugAdapterDescriptor(session);
  return { session, tracker: editor.trackers.createDebugAdapterTracker(session) };
}

const request = (command, args) => ({ type: "request", command, arguments: args });

test("a restart that replaces the adapter keeps the session and tells adapters apart", async (t) => {
  const place = setUp(t);
  const editor = place.open();
  const { session, tracker } = await running(place, editor);
  tracker.onDidSendMessage({ type: "event", event: "exited", body: { exitCode: 7 } });
  // What VS Code sends for a Restart of an adapter that cannot restart the program itself.
  tracker.onWillReceiveMessage(request("terminate", { restart: true }));
  tracker.onDidSendMessage({ type: "event", event: "exited", body: { exitCode: 0 } });
  tracker.onWillReceiveMessage(request("disconnect", { restart: false, terminateDebuggee: false }));
  editor.terminated(session);
  assert.equal(editor.receiver.sessions.size, 1, "the session is still known");

  const adapter = editor.factory.createDebugAdapterDescriptor(session);
  assert.deepEqual(adapter.args.slice(-2), ["--start", "2"]);
  const second = editor.trackers.createDebugAdapterTracker(session);
  // The first adapter is late with something. It is still its own.
  tracker.onDidSendMessage({ type: "event", event: "exited", body: { exitCode: 9 } });
  second.onDidSendMessage({ type: "event", event: "exited", body: { exitCode: 3 } });
  second.onWillReceiveMessage(request("terminate", { restart: false }));
  second.onWillReceiveMessage(request("disconnect", { restart: false }));
  editor.terminated(session);
  assert.deepEqual(place.notices(), [
    { start: 1, event: "exited", restarts: 0, exitCode: 7 },
    { start: 1, event: "restartRequested", restarts: 0 },
    { start: 1, event: "exited", restarts: 0, exitCode: 0 },
    { start: 1, event: "exited", restarts: 0, exitCode: 9 },
    { start: 2, event: "exited", restarts: 0, exitCode: 3 },
    { start: 2, event: "disconnecting" },
    { start: 2, event: "ended" },
  ]);
  assert.equal(editor.receiver.sessions.size, 0);
  assert.throws(() => editor.factory.createDebugAdapterDescriptor(session), /not started by atc/);
});

test("a restart whose next adapter does not come ends the session", async (t) => {
  const place = setUp(t, { restartLimit: 50 });
  const editor = place.open();
  const { session, tracker } = await running(place, editor);
  tracker.onWillReceiveMessage(request("disconnect", { restart: true, terminateDebuggee: true }));
  editor.terminated(session);
  await until("the end", () => editor.receiver.sessions.size === 0);
  assert.deepEqual(place.notices(), [
    { start: 1, event: "restartRequested", restarts: 0 },
    { start: 2, event: "ended" },
  ]);
});

test("no adapter is started once atc asked to stop, also between two of them", async (t) => {
  const place = setUp(t);
  const editor = place.open();
  const { session, tracker } = await running(place, editor);
  tracker.onWillReceiveMessage(request("terminate", { restart: true }));
  editor.terminated(session);
  protocol.publish(path.join(place.directory, "stop.json"), {});
  assert.throws(() => editor.factory.createDebugAdapterDescriptor(session), /atc ended the debug session/);
  // VS Code ends its debug session then.
  editor.terminated(session);
  assert.equal(editor.receiver.sessions.size, 0);
  assert.deepEqual(place.notices().at(-1), { start: 1, event: "ended" });
});

test("configurations that atc did not request are not started", (t) => {
  const editor = setUp(t).open();
  for (const configuration of [{ type: "atc" }, { type: "atc", atcSession: ID, program: "/bin/sh" }]) {
    assert.equal(editor.provider.resolveDebugConfiguration(undefined, configuration), undefined);
  }
  assert.match(editor.errors[0], /atc debugger start/);
});

test("registrations are removed when a window closes or was killed", (t) => {
  const place = setUp(t);
  fs.writeFileSync(path.join(place.state.editors, "99999999-ab.json"), "{}");
  const editor = place.open();
  assert.deepEqual(fs.readdirSync(place.state.editors), [`${editor.receiver.instance}.json`]);
  editor.receiver.dispose();
  assert.deepEqual(fs.readdirSync(place.state.editors), []);
});
