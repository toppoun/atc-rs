"use strict";

const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const { test } = require("node:test");

const adapters = require("../lib/adapters");
const protocol = require("../lib/protocol");
const { ADAPTER, ID, WINDOWS, setUp, unreadable, until } = require("../test-support/editor");

/** The mark of a notice that can mean nothing else, if `condition`. */
const certainIf = (condition) => (condition ? { certain: true } : {});

/** Where the host of an adapter runs: on Windows outside the session, which the host requires. */
function expectHostDirectory(place, options) {
  if (WINDOWS) {
    assert.equal(options.cwd, adapters.systemDirectory());
    assert.ok(!options.cwd.toLowerCase().startsWith(place.root.toLowerCase()), options.cwd);
  } else {
    assert.deepEqual(options, { cwd: place.directory });
  }
}

test("a request is claimed, started, reported, and stopped", async (t) => {
  const place = setUp(t);
  const editor = await place.open();
  place.request();
  const { configuration, options } = await until("the debug session", () => editor.started[0]);
  assert.deepEqual(protocol.read(path.join(place.directory, "claim.json")), {
    session: ID,
    instance: editor.receiver.instance,
  });
  assert.deepEqual(place.calls(), [`debugger check --session ${ID}`]);
  assert.deepEqual(options, { suppressSaveBeforeStart: true });
  assert.equal(editor.provider.resolveDebugConfiguration(undefined, configuration), configuration);
  assert.equal(configuration.cwd, place.contest);
  assert.equal("env" in configuration, false);

  const session = { configuration };
  const adapter = editor.factory.createDebugAdapterDescriptor(session);
  assert.equal(adapter.command, place.executable);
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
  expectHostDirectory(place, adapter.options);
  const tracker = editor.trackers.createDebugAdapterTracker(session);
  tracker.onWillReceiveMessage({ type: "request", command: "launch" });
  tracker.onWillReceiveMessage({ type: "request", command: "restart" });
  tracker.onDidSendMessage({ type: "event", event: "stopped", body: {} });
  tracker.onDidSendMessage({ type: "event", event: "exited", body: { exitCode: 3 } });
  tracker.onWillReceiveMessage({ type: "request", command: "terminate" });
  tracker.onWillReceiveMessage({ type: "request", command: "disconnect" });
  // The host ends after VS Code asked it to.
  tracker.onExit(0, undefined);

  assert.deepEqual(editor.stopped, []);
  protocol.publish(path.join(place.directory, "stop.json"), {});
  await until("the stop", () => editor.stopped.length > 0);
  assert.deepEqual(editor.stopped, [session]);
  editor.terminated(session);
  assert.deepEqual(place.notices(), [
    { start: 1, event: "restartRequested", restarts: 1 },
    // The adapter goes on after `restart`, so what it says about the next run is certain.
    { start: 1, event: "exited", restarts: 1, exitCode: 3, certain: true },
    { start: 1, event: "disconnecting" },
    { start: 1, event: "ended" },
  ]);
  assert.throws(() => editor.factory.createDebugAdapterDescriptor(session), /not started by atc/);
});

test("the launch configuration is the one of the adapter that atc asked for", async (t) => {
  const place = setUp(t);
  const editor = await place.open();
  place.request();
  const { configuration } = await until("the debug session", () => editor.started[0]);
  if (WINDOWS) {
    assert.deepEqual(configuration, {
      type: "atc",
      request: "launch",
      name: "atc: A.cpp (Sample 1)",
      cwd: place.contest,
      internalConsoleOptions: "neverOpen",
      program: path.join(place.directory, "program", "main.exe"),
      args: `< "${path.join(place.directory, "input")}" > \\\\.\\pipe\\atc-debugger-${ID}-out 2> \\\\.\\pipe\\atc-debugger-${ID}-err`,
      atcSession: ID,
    });
  } else {
    assert.equal(configuration.program, path.join(place.directory, "program", "main"));
    assert.equal(configuration.launchCommands.length, 1);
    assert.equal("sourceMap" in configuration, false);
  }
});

test("only a window that shows the contest reacts, and only one of them", async (t) => {
  const place = setUp(t);
  const other = path.join(place.root, "work 日本語", "ab");
  fs.mkdirSync(other);
  const outside = await place.open([other]);
  const windows = [await place.open(), await place.open([path.dirname(place.contest)])];
  place.request();
  await until("a debug session", () => windows.some((window) => window.started.length > 0));
  await new Promise((resolve) => setTimeout(resolve, 300));
  assert.equal(windows.flatMap((window) => window.started).length, 1);
  assert.deepEqual(outside.started, []);
  assert.deepEqual(place.replies(), []);
});

test("a contest below the folder of the window is found", async (t) => {
  const place = setUp(t);
  const editor = await place.open([place.root]);
  place.request();
  const { configuration, folder } = await until("the debug session", () => editor.started[0]);
  assert.equal(folder.uri.fsPath, place.root);
  assert.equal(configuration.cwd, place.contest);
  assert.equal("sourceMap" in configuration, false);
});

test("a folder on another drive or with a similar name does not contain the contest", () => {
  const { contains } = require("../lib/receiver");
  // The rule of this system, with the paths of this system.
  const base = path.dirname(path.dirname(require.resolve("../lib/receiver")));
  assert.equal(contains(base, path.join(base, "lib")), true);
  assert.equal(contains(base, base), true);
  assert.equal(contains(path.join(base, "li"), path.join(base, "lib")), false);
  assert.equal(contains(path.join(base, "lib"), base), false);
  assert.equal(contains(base, path.join(base, "..lib")), true);
  if (WINDOWS) {
    assert.equal(contains("C:\\work", "D:\\work\\abc"), false);
    assert.equal(contains("C:\\Work", "c:\\work\\abc"), true);
    assert.equal(contains("C:\\", "C:\\work\\abc"), true);
  } else {
    assert.equal(contains("/work", "/Work/abc"), false);
    assert.equal(contains("/", "/work/abc"), true);
  }
});

test("a request is found after the window opens the folder", async (t) => {
  const place = setUp(t);
  const editor = await place.open([]);
  place.request();
  await new Promise((resolve) => setTimeout(resolve, 100));
  editor.vscode.workspace.workspaceFolders = [{ uri: { scheme: "file", fsPath: place.contest } }];
  editor.foldersChanged();
  await until("the debug session", () => editor.started.length > 0);
  const registration = protocol.read(path.join(place.state.editors, `${editor.receiver.instance}.json`));
  assert.deepEqual(registration.workspaceFolders, [place.contest]);
});

// macOS maps the paths for LLDB. GDB maps none, so on Windows the window has to show the contest
// where it is (DBG1_WINDOWS_SPEC.md 7.1, 7.2).
test("a folder that was opened through a link is mapped, or refused where it cannot be", async (t) => {
  const place = setUp(t);
  const link = path.join(place.root, "link");
  fs.symlinkSync(path.dirname(place.contest), link, WINDOWS ? "junction" : undefined);
  const editor = await place.open([link]);
  place.request();
  if (WINDOWS) {
    await until("the reply", () => place.replies().length > 0);
    const [reply] = place.replies();
    assert.match(reply, /junction/);
    assert.ok(reply.includes(`open ${place.contest} itself`), reply);
    assert.deepEqual(editor.started, []);
    assert.equal(fs.existsSync(path.join(place.directory, "claim.json")), false);
  } else {
    const { configuration } = await until("the debug session", () => editor.started[0]);
    assert.deepEqual(configuration.sourceMap, [[place.contest, path.join(link, "abc")]]);
  }
});

test(
  "another letter case is the same folder on Windows",
  { skip: !WINDOWS && "letter case decides about paths on macOS" },
  async (t) => {
    const place = setUp(t);
    const shown = path.dirname(place.contest).toUpperCase();
    const editor = await place.open([shown]);
    place.request();
    const { configuration } = await until("the debug session", () => editor.started[0]);
    assert.equal(configuration.cwd, place.contest);
    assert.equal("sourceMap" in configuration, false);
    assert.deepEqual(place.replies(), []);
  },
);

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
  ["an unknown adapter", {}, { adapter: "something-new" }, /does not know the debug adapter "something-new"/],
]) {
  test(`${name} is refused with the reason`, async (t) => {
    const place = setUp(t, options);
    const editor = await place.open();
    place.request(change);
    await until("the reply", () => place.replies().length > 0);
    assert.match(place.replies()[0], expected);
    assert.deepEqual(editor.started, []);
    assert.equal(fs.existsSync(path.join(place.directory, "claim.json")), false);
  });
}

test("a missing atc is explained with the setting for it", async (t) => {
  const place = setUp(t);
  const editor = await place.open();
  editor.executable = path.join(place.root, WINDOWS ? "missing.exe" : "missing");
  place.request();
  await until("the reply", () => place.replies().length > 0);
  assert.match(place.replies()[0], /atc\.executablePath/);
  assert.deepEqual(editor.started, []);
});

// On Windows the extension needs atc to find the state of the debugger (DBG1_WINDOWS_SPEC.md 8.1).
test(
  "a window that cannot find atc says how to set it, and starts once it is set",
  { skip: !WINDOWS && "the extension needs atc to start only on Windows" },
  async (t) => {
    const place = setUp(t);
    const editor = await place.open(undefined, path.join(place.root, "missing.exe"));
    assert.equal(editor.receiver, undefined);
    assert.match(editor.warnings[0], /cannot find .*missing\.exe.*"atc\.executablePath"/);
    assert.ok(place.logged.some((line) => /atc\.executablePath/.test(line)), place.logged.join("\n"));
    assert.equal(fs.existsSync(place.state.editors) && fs.readdirSync(place.state.editors).length > 0, false);
    // Another setting changes nothing.
    editor.configurationChanged({ affectsConfiguration: () => false });
    assert.equal(editor.receiver, undefined);
    editor.setExecutable(place.executable);
    await until("the registration", () => editor.receiver);
    assert.deepEqual(fs.readdirSync(place.state.editors), [`${editor.receiver.instance}.json`]);
    place.request();
    await until("the debug session", () => editor.started.length > 0);
  },
);

// E-1 of DBG1_WE_REVIEW_R1.md: a change while atc is asked with the setting before is not lost.
test(
  "a setting of atc that changes while the window opens the state is used then",
  { skip: !WINDOWS && "the extension asks atc for the state only on Windows" },
  async (t) => {
    const place = setUp(t);
    const editor = await place.open(undefined, path.join(place.root, "missing.exe"), {
      meanwhile: (editor) => editor.setExecutable(place.executable),
    });
    assert.ok(editor.receiver, place.logged.join("\n"));
    place.request();
    await until("the debug session", () => editor.started.length > 0);
  },
);

// E-3 of DBG1_WE_REVIEW_R1.md: on Windows, writing the registration can fail for a moment.
test("a window whose start failed midway leaves nothing of it and tries again", async (t) => {
  const place = setUp(t);
  let failures = 1;
  const editor = await place.open(undefined, undefined, {
    retryDelay: 100,
    prepare: (editor) => {
      const register = editor.vscode.debug.registerDebugConfigurationProvider;
      editor.vscode.debug.registerDebugConfigurationProvider = (...args) => {
        if (failures-- > 0) throw new Error("busy for a moment");
        return register(...args);
      };
    },
  });
  assert.equal(editor.receiver, undefined);
  assert.ok(place.logged.some((line) => line.includes("busy for a moment")), place.logged.join("\n"));
  assert.deepEqual(fs.readdirSync(place.state.editors), [], "the registration of the failed start was left");
  assert.deepEqual(editor.warnings, []);
  await until("the next start", () => editor.receiver);
  assert.deepEqual(fs.readdirSync(place.state.editors), [`${editor.receiver.instance}.json`]);
  place.request();
  await until("the debug session", () => editor.started.length > 0);
});

test("a state directory that atc refuses keeps the window from registering", { skip: !WINDOWS && "atc names it only on Windows" }, async (t) => {
  for (const [answer, expected] of [
    [{ protocol: 2, status: "rejected", message: "it contains characters outside ASCII" }, /outside ASCII/],
    [{ protocol: 3, status: "ready", directory: "C:\\" }, /does not match/],
    ["error: unrecognized subcommand 'state'", /does not match/],
  ]) {
    const place = setUp(t);
    fs.writeFileSync(path.join(place.root, "state-answer"), typeof answer === "string" ? answer : JSON.stringify(answer));
    const editor = await place.open();
    assert.equal(editor.receiver, undefined);
    assert.ok(place.logged.some((line) => expected.test(line)), place.logged.join("\n"));
    assert.match(editor.warnings[0], expected);
  }
  // A link in place of the directory that atc names is not used.
  const place = setUp(t);
  const elsewhere = path.join(place.root, "elsewhere");
  for (const name of ["editors", "requests", "sessions"]) fs.mkdirSync(path.join(elsewhere, name), { recursive: true });
  const link = path.join(place.root, "link");
  fs.symlinkSync(elsewhere, link, "junction");
  fs.writeFileSync(path.join(place.root, "state-answer"), JSON.stringify({ protocol: 2, status: "ready", directory: link }));
  const editor = await place.open();
  assert.equal(editor.receiver, undefined);
  assert.deepEqual(fs.readdirSync(path.join(elsewhere, "editors")), []);
  // Nor one with a junction above it (E-2 of DBG1_WE_REVIEW_R1.md); atc would refuse its sessions.
  const above = setUp(t);
  const real = path.join(above.root, "real");
  for (const name of ["editors", "requests", "sessions"]) fs.mkdirSync(path.join(real, "atc", "debugger", name), { recursive: true });
  const junction = path.join(above.root, "junction");
  fs.symlinkSync(real, junction, "junction");
  const named = path.join(junction, "atc", "debugger");
  fs.writeFileSync(path.join(above.root, "state-answer"), JSON.stringify({ protocol: 2, status: "ready", directory: named }));
  const refused = await above.open();
  assert.equal(refused.receiver, undefined);
  assert.ok(above.logged.some((line) => line.includes("on disk now")), above.logged.join("\n"));
  assert.deepEqual(fs.readdirSync(path.join(real, "atc", "debugger", "editors")), []);
});

test("unsaved changes are refused with the reason", async (t) => {
  const place = setUp(t);
  const editor = await place.open([]);
  const source = path.join(place.contest, "A.cpp");
  // As VS Code names the document: on Windows with a small drive letter.
  const named = WINDOWS ? source[0].toLowerCase() + source.slice(1) : source;
  editor.vscode.workspace.textDocuments.push({ isDirty: true, uri: { fsPath: named } });
  editor.vscode.workspace.workspaceFolders = [{ uri: { scheme: "file", fsPath: place.contest } }];
  editor.foldersChanged();
  place.request();
  await until("the reply", () => place.replies().some((reply) => /unsaved changes/.test(reply)));
});

test("a session that VS Code does not start is reported", async (t) => {
  const place = setUp(t);
  const editor = await place.open();
  editor.startResult = false;
  place.request();
  await until("the notice", () => place.notices().length > 0);
  // No adapter was started.
  assert.deepEqual(place.notices()[0], { start: 0, event: "startFailed", message: "VS Code did not start the debug session" });
  assert.equal(editor.receiver.sessions.size, 0);
});

test("a session whose files disappeared is stopped", async (t) => {
  const place = setUp(t);
  const editor = await place.open();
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
  const editor = await place.open();
  const { session, tracker } = await running(place, editor);
  tracker.onDidSendMessage({ type: "event", event: "exited", body: { exitCode: 7 } });
  // What VS Code sends for a Restart of an adapter that cannot restart the program itself.
  tracker.onWillReceiveMessage(request("terminate", { restart: true }));
  tracker.onDidSendMessage({ type: "event", event: "exited", body: { exitCode: 0 } });
  tracker.onWillReceiveMessage(request("disconnect", { restart: false, terminateDebuggee: false }));
  // The old adapter ends; that ends nothing here.
  tracker.onExit(0, undefined);
  editor.terminated(session);
  assert.equal(editor.receiver.sessions.size, 1, "the session is still known");

  const adapter = editor.factory.createDebugAdapterDescriptor(session);
  assert.deepEqual(adapter.args.slice(-2), ["--start", "2"]);
  expectHostDirectory(place, adapter.options);
  const second = editor.trackers.createDebugAdapterTracker(session);
  // The first adapter is late with something. It is still its own.
  tracker.onDidSendMessage({ type: "event", event: "exited", body: { exitCode: 9 } });
  second.onDidSendMessage({ type: "event", event: "exited", body: { exitCode: 3 } });
  second.onWillReceiveMessage(request("terminate", { restart: false }));
  second.onWillReceiveMessage(request("disconnect", { restart: false }));
  editor.terminated(session);
  assert.deepEqual(place.notices(), [
    { start: 1, event: "exited", restarts: 0, exitCode: 7, certain: true },
    { start: 1, event: "restartRequested", restarts: 0 },
    { start: 1, event: "exited", restarts: 0, exitCode: 0 },
    { start: 1, event: "exited", restarts: 0, exitCode: 9 },
    { start: 2, event: "exited", restarts: 0, exitCode: 3, certain: true },
    { start: 2, event: "disconnecting" },
    { start: 2, event: "ended" },
  ]);
  assert.equal(editor.receiver.sessions.size, 0);
  assert.throws(() => editor.factory.createDebugAdapterDescriptor(session), /not started by atc/);
});

/** A Restart of the first adapter: VS Code ends it and starts adapter 2. */
async function restarted(place, editor) {
  const { session, tracker } = await running(place, editor);
  tracker.onWillReceiveMessage(request("terminate", { restart: true }));
  tracker.onWillReceiveMessage(request("disconnect", { restart: false, terminateDebuggee: false }));
  tracker.onExit(0, undefined);
  editor.terminated(session);
  editor.factory.createDebugAdapterDescriptor(session);
  return { session, second: editor.trackers.createDebugAdapterTracker(session) };
}

const OVERLAPPING = "only an adapter that a Restart replaces (GDB on Windows)";

// F-4 of DBG1-WF, as VS Code 1.150 did it: a second Restart that overlaps the first one closes the
// adapter that the first one just started with a bare `disconnect`, and starts the next one.
test("a Restart that overlaps another one is a Restart of the adapter that VS Code closes for it", { skip: ADAPTER !== "gdb" && OVERLAPPING }, async (t) => {
  const place = setUp(t);
  const editor = await place.open();
  const { session, second } = await restarted(place, editor);
  second.onWillReceiveMessage(request("initialize", {}));
  second.onWillReceiveMessage(request("disconnect", { restart: false }));
  const adapter = editor.factory.createDebugAdapterDescriptor(session);
  assert.deepEqual(adapter.args.slice(-2), ["--start", "3"]);
  const third = editor.trackers.createDebugAdapterTracker(session);
  // The closed adapter ends later; that is part of the Restart.
  second.onExit(1, undefined);
  third.onWillReceiveMessage(request("terminate", { restart: false }));
  third.onWillReceiveMessage(request("disconnect", { restart: false }));
  editor.terminated(session);
  assert.deepEqual(place.notices(), [
    { start: 1, event: "restartRequested", restarts: 0 },
    { start: 2, event: "restartRequested", restarts: 0 },
    { start: 3, event: "disconnecting", certain: true },
    { start: 3, event: "ended" },
  ]);
});

test("a bare disconnect of an adapter that a Restart started is a Stop unless the next adapter comes", { skip: ADAPTER !== "gdb" && OVERLAPPING }, async (t) => {
  // It ends.
  let place = setUp(t);
  let editor = await place.open();
  let { session, second } = await restarted(place, editor);
  second.onWillReceiveMessage(request("disconnect", { restart: false }));
  assert.equal(place.notices().length, 1, "said before it is explained");
  second.onExit(0, undefined);
  editor.terminated(session);
  assert.deepEqual(place.notices().slice(1), [
    { start: 2, event: "disconnecting" },
    { start: 2, event: "ended" },
  ]);
  // Nothing more happens within the limit.
  place = setUp(t);
  editor = await place.open();
  ({ session, second } = await restarted(place, editor));
  second.onWillReceiveMessage(request("disconnect", { restart: false }));
  await until("the Stop", () => place.notices().length === 2);
  assert.deepEqual(place.notices()[1], { start: 2, event: "disconnecting" });
  // atc ends the session before the next adapter starts: no Restart, no next adapter.
  place = setUp(t);
  editor = await place.open();
  ({ session, second } = await restarted(place, editor));
  second.onWillReceiveMessage(request("disconnect", { restart: false }));
  protocol.publish(path.join(place.directory, "stop.json"), {});
  assert.throws(() => editor.factory.createDebugAdapterDescriptor(session), /atc ended the debug session/);
  assert.deepEqual(place.notices().slice(1), [
    { start: 2, event: "disconnecting" },
    { start: 3, event: "ended" },
  ]);
});

test("only a bare disconnect of an adapter that a Restart started waits to be explained", async (t) => {
  // The first adapter of the session: a Stop at once.
  let place = setUp(t);
  let editor = await place.open();
  const first = await running(place, editor);
  first.tracker.onWillReceiveMessage(request("disconnect", { restart: false }));
  assert.deepEqual(place.notices(), [{ start: 1, event: "disconnecting", ...certainIf(ADAPTER === "lldb-dap") }]);
  if (ADAPTER !== "gdb") return;
  // After the program ended (`terminated`), or after `terminate`: a Stop at once.
  for (const [before, certain] of [
    [(tracker) => tracker.onDidSendMessage({ type: "event", event: "terminated" }), false],
    [(tracker) => tracker.onWillReceiveMessage(request("terminate", { restart: false })), true],
  ]) {
    place = setUp(t);
    editor = await place.open();
    const { second } = await restarted(place, editor);
    before(second);
    second.onWillReceiveMessage(request("disconnect", { restart: false }));
    assert.deepEqual(place.notices().slice(1), [{ start: 2, event: "disconnecting", ...certainIf(certain) }]);
  }
});

test("only GDB has an adapter that a Restart replaces", () => {
  assert.equal(adapters.isReplacedByRestart("gdb"), true);
  assert.equal(adapters.isReplacedByRestart("lldb-dap"), false);
  assert.equal(adapters.isReplacedByRestart("unknown"), false);
  assert.equal(adapters.isStop("unknown", "disconnect"), false);
});

test("a restart whose next adapter does not come ends the session", async (t) => {
  const place = setUp(t, { restartLimit: 50 });
  const editor = await place.open();
  const { session, tracker } = await running(place, editor);
  tracker.onWillReceiveMessage(request("disconnect", { restart: true, terminateDebuggee: true }));
  editor.terminated(session);
  await until("the end", () => editor.receiver.sessions.size === 0);
  assert.deepEqual(place.notices(), [
    { start: 1, event: "restartRequested", restarts: 0 },
    { start: 2, event: "ended" },
  ]);
});

// VS Code sends `terminate` and `disconnect` to an adapter that failed as well, after it reported
// the failure. They are no Stop, and atc must not take them for one (DBG1_WINDOWS_SPEC.md 2.2, 2.5).
for (const [name, failure] of [
  ["an error of the adapter", (tracker) => tracker.onError(new Error("connection closed"))],
  ["the end of its host", (tracker) => tracker.onExit(1, undefined)],
  ["the end of its host by a signal", (tracker) => tracker.onExit(undefined, "SIGKILL")],
]) {
  test(`what VS Code asks after ${name} is no Stop and no Restart`, async (t) => {
    const place = setUp(t);
    const editor = await place.open();
    const { session, tracker } = await running(place, editor);
    tracker.onDidSendMessage({ type: "event", event: "stopped", body: {} });
    failure(tracker);
    tracker.onWillReceiveMessage(request("terminate", { restart: true }));
    tracker.onWillReceiveMessage(request("terminate"));
    tracker.onWillReceiveMessage(request("disconnect", { restart: false }));
    tracker.onExit(1, undefined);
    editor.terminated(session);
    // Only the end of the debug session: atc judges the end of the adapter itself.
    assert.deepEqual(place.notices(), [{ start: 1, event: "ended" }]);
    assert.equal(editor.receiver.sessions.size, 0);
  });
}

test("a Stop stays a Stop when the adapter ends after it", async (t) => {
  const place = setUp(t);
  const editor = await place.open();
  const { session, tracker } = await running(place, editor);
  tracker.onWillReceiveMessage(request("terminate"));
  tracker.onDidSendMessage({ type: "event", event: "exited", body: { exitCode: 0 } });
  tracker.onWillReceiveMessage(request("disconnect", { restart: false }));
  // VS Code ends the host in any case, also with an error.
  tracker.onError(new Error("write EPIPE"));
  tracker.onExit(1, undefined);
  tracker.onWillReceiveMessage(request("disconnect", { restart: false }));
  editor.terminated(session);
  assert.deepEqual(place.notices(), [
    { start: 1, event: "disconnecting", ...certainIf(ADAPTER === "gdb") },
    { start: 1, event: "exited", restarts: 0, exitCode: 0 },
    { start: 1, event: "ended" },
  ]);
});

// A failure that the replaced adapter reports late belongs to it alone: the next adapter's Stop is
// still a Stop (DBG1_WE_REVIEW_R1.md 4).
test("a late failure of the replaced adapter changes nothing for the next one", async (t) => {
  const place = setUp(t);
  const editor = await place.open();
  const { session, tracker } = await running(place, editor);
  tracker.onWillReceiveMessage(request("terminate", { restart: true }));
  editor.terminated(session);
  editor.factory.createDebugAdapterDescriptor(session);
  const second = editor.trackers.createDebugAdapterTracker(session);
  // The first adapter reports its end only after the next one started.
  tracker.onError(new Error("connection closed"));
  tracker.onExit(1, undefined);
  second.onWillReceiveMessage(request("terminate"));
  second.onWillReceiveMessage(request("disconnect", { restart: false }));
  editor.terminated(session);
  assert.deepEqual(place.notices(), [
    { start: 1, event: "restartRequested", restarts: 0 },
    { start: 2, event: "disconnecting", ...certainIf(ADAPTER === "gdb") },
    { start: 2, event: "ended" },
  ]);
  assert.equal(editor.receiver.sessions.size, 0);
});

const exited = (body) => ({ type: "event", event: "exited", body });
const TERMINATED = { type: "event", event: "terminated" };

/**
 * The notices that atc gets after `steps`: messages of the adapter (events and responses) and of VS
 * Code (requests), in their order.
 */
async function sent(t, adapter, steps) {
  const place = setUp(t);
  const editor = await place.open();
  place.request({ adapter });
  const { configuration } = await until("the debug session", () => editor.started[0]);
  const session = { configuration };
  editor.factory.createDebugAdapterDescriptor(session);
  const tracker = editor.trackers.createDebugAdapterTracker(session);
  for (const step of steps) {
    if (step.type === "request") tracker.onWillReceiveMessage(step);
    else tracker.onDidSendMessage(step);
  }
  return place.notices();
}

/** The same, every notice as its event, its exit code, and whether it is certain. */
async function told(t, adapter, steps) {
  return (await sent(t, adapter, steps)).map(({ event, restarts, exitCode, certain }) => {
    assert.ok(certain === undefined || certain === true, String(certain));
    return [event, ...(event === "disconnecting" ? [] : [restarts]), ...(event === "exited" ? [exitCode] : []), certain === true];
  });
}

for (const [adapter, stop, other] of [
  ["gdb", "terminate", "disconnect"],
  ["lldb-dap", "disconnect", "terminate"],
]) {
  test(`${adapter}: an exit code is certain only before VS Code ends the adapter`, async (t) => {
    for (const exitCode of [0, 3, -1073741819]) {
      assert.deepEqual(await told(t, adapter, [exited({ exitCode })]), [["exited", 0, exitCode, true]]);
    }
    // No code: atc is told 0 as before, but that says nothing.
    for (const body of [undefined, {}, { exitCode: null }]) {
      assert.deepEqual(await told(t, adapter, [exited(body)]), [["exited", 0, 0, false]]);
    }
    for (const command of [stop, other]) {
      const [, code] = await told(t, adapter, [request(command), exited({ exitCode: 0 })]);
      assert.deepEqual(code, ["exited", 0, 0, false], command);
      const [, replaced] = await told(t, adapter, [request(command, { restart: true }), exited({ exitCode: 0 })]);
      assert.deepEqual(replaced, ["exited", 0, 0, false], command);
    }
  });

  test(`${adapter}: a Stop is certain only if nothing else can have ended the session`, async (t) => {
    const last = async (...steps) => (await told(t, adapter, steps)).at(-1);
    assert.deepEqual(await last(request(stop)), ["disconnecting", true]);
    assert.deepEqual(await last(request(stop, { restart: false })), ["disconnecting", true]);
    // Only the first request counts, and only the one that a Stop sends.
    assert.deepEqual(await told(t, adapter, [request(stop), request(other)]), [["disconnecting", true]]);
    assert.deepEqual(await told(t, adapter, [request(other), request(stop)]), [["disconnecting", false]]);
    // VS Code cleans up after the end of the program.
    assert.deepEqual(await last(exited({ exitCode: 0 }), request(stop)), ["disconnecting", false]);
    assert.deepEqual(await last(exited(undefined), request(stop)), ["disconnecting", false]);
    assert.deepEqual(await last(TERMINATED, request(stop)), ["disconnecting", false]);
    // And after a launch that failed. One that succeeded, or another failure, changes nothing.
    const response = (command, success) => ({ type: "response", command, success });
    assert.deepEqual(await last(response("launch", false), request(stop)), ["disconnecting", false]);
    assert.deepEqual(await last(response("launch", true), request(stop)), ["disconnecting", true]);
    assert.deepEqual(await last(response("evaluate", false), request(stop)), ["disconnecting", true]);
  });

  // atc reads a failure of the start and this notice in one look, and cannot tell the order.
  test(`${adapter}: what VS Code asks after a failed launch says so`, async (t) => {
    const launch = (success) => ({ type: "response", command: "launch", success });
    for (const [steps, launchFailed] of [
      [[launch(false), request(stop)], true],
      [[launch(false), request(other)], true],
      [[launch(true), request(stop)], undefined],
      [[request(stop), launch(false)], undefined],
      [[exited({ exitCode: 1 }), TERMINATED, request(stop)], undefined],
      // Another run, which the failure says nothing about.
      [[launch(false), request("restart"), request(stop)], undefined],
    ]) {
      const notices = (await sent(t, adapter, steps)).filter(({ event }) => event === "disconnecting");
      assert.deepEqual(notices.map((notice) => notice.launchFailed), [launchFailed], JSON.stringify(steps));
    }
  });

  test(`${adapter}: a restart in the same adapter starts anew what is certain`, async (t) => {
    const restart = request("restart");
    for (const count of [1, 3]) {
      const before = Array.from({ length: count }, () => [exited({ exitCode: 9 }), TERMINATED, restart]).flat();
      for (const exitCode of [0, 7]) {
        const notices = await told(t, adapter, [...before, exited({ exitCode }), request(stop)]);
        assert.deepEqual(notices.slice(-2), [
          ["exited", count, exitCode, true],
          ["disconnecting", false],
        ]);
        assert.deepEqual(notices.slice(-3)[0], ["restartRequested", count, false]);
      }
      const notices = await told(t, adapter, [...before, request(stop)]);
      assert.deepEqual(notices.at(-1), ["disconnecting", true]);
    }
    // A launch that failed is not undone by it.
    const failed = [{ type: "response", command: "launch", success: false }, restart, request(stop)];
    assert.deepEqual((await told(t, adapter, failed)).at(-1), ["disconnecting", false]);
  });
}

test("what ends while a disconnect waits to be explained is not certain", { skip: ADAPTER !== "gdb" && OVERLAPPING }, async (t) => {
  const place = setUp(t);
  const editor = await place.open();
  const { session, second } = await restarted(place, editor);
  second.onWillReceiveMessage(request("disconnect", { restart: false }));
  second.onDidSendMessage(exited({ exitCode: 0 }));
  second.onExit(0, undefined);
  editor.terminated(session);
  assert.deepEqual(place.notices().slice(1), [
    { start: 2, event: "exited", restarts: 0, exitCode: 0 },
    { start: 2, event: "disconnecting" },
    { start: 2, event: "ended" },
  ]);
});

test("no adapter is started once atc asked to stop, also between two of them", async (t) => {
  const place = setUp(t);
  const editor = await place.open();
  const { session, tracker } = await running(place, editor);
  tracker.onWillReceiveMessage(request("terminate", { restart: true }));
  editor.terminated(session);
  protocol.publish(path.join(place.directory, "stop.json"), {});
  assert.throws(() => editor.factory.createDebugAdapterDescriptor(session), /atc ended the debug session/);
  // Nothing of the session stays, whether or not VS Code says that its debug session ended (L-2).
  assert.equal(editor.receiver.sessions.size, 0);
  assert.deepEqual(place.notices().at(-1), { start: 2, event: "ended" });
  editor.terminated(session);
  assert.equal(place.notices().length, 2);
});

test("an adapter that is refused leaves nothing of the session behind", async (t) => {
  for (const ending of ["stop", "removed"]) {
    const place = setUp(t, { restartLimit: 100 });
    const editor = await place.open();
    place.request();
    const { configuration } = await until("the debug session", () => editor.started[0]);
    const session = { configuration };
    if (ending === "stop") {
      protocol.publish(path.join(place.directory, "stop.json"), {});
      assert.throws(() => editor.factory.createDebugAdapterDescriptor(session), /atc ended the debug session/);
      // The first adapter never came.
      assert.deepEqual(place.notices(), [{ start: 1, event: "ended" }]);
    } else {
      fs.rmSync(place.directory, { recursive: true });
      assert.throws(() => editor.factory.createDebugAdapterDescriptor(session), /atc ended the debug session/);
    }
    assert.equal(editor.receiver.sessions.size, 0, ending);
    // No timer looks at the session any more, and no later report adds to it.
    await new Promise((resolve) => setTimeout(resolve, 400));
    assert.deepEqual(editor.stopped, [], ending);
    editor.terminated(session);
    if (ending === "stop") assert.equal(place.notices().length, 1);
  }
});

test("configurations that atc did not request are not started", async (t) => {
  const editor = await setUp(t).open();
  for (const configuration of [{ type: "atc" }, { type: "atc", atcSession: ID, program: "/bin/sh" }]) {
    assert.equal(editor.provider.resolveDebugConfiguration(undefined, configuration), undefined);
  }
  assert.match(editor.errors[0], /select a sample in Watch and press D/);
  assert.match(editor.errors[0], /atc debugger start/);
});

test("registrations are removed when a window closes or was killed", async (t) => {
  const place = setUp(t);
  // Make the state directory, as the first window would.
  (await place.open([])).activation.dispose();
  fs.writeFileSync(path.join(place.state.editors, "99999999-ab.json"), "{}");
  const editor = await place.open();
  assert.deepEqual(fs.readdirSync(place.state.editors), [`${editor.receiver.instance}.json`]);
  editor.receiver.dispose();
  assert.deepEqual(fs.readdirSync(place.state.editors), []);
});

test("a request that cannot be read now is read again, and one that is no request is passed over", async (t) => {
  const place = setUp(t);
  const file = path.join(place.state.requests, `${ID}.json`);
  const first = await place.open();
  fs.mkdirSync(file);
  first.receiver.scan();
  await until("the look", () => place.logged.some((line) => line.includes("not a regular file")));
  assert.ok(first.receiver.seen.has(ID), "a directory never becomes a request");
  first.activation.dispose();
  fs.rmSync(file, { recursive: true });

  // Unreadable before a window looks at it.
  place.request();
  const readable = await unreadable(file);
  let editor;
  try {
    editor = await place.open();
    await until("the failed look", () => place.logged.some((line) => line.startsWith(`request ${ID}: Error: E`)));
    assert.equal(editor.receiver.seen.has(ID), false, "it is read again");
    assert.deepEqual(editor.started, []);
  } finally {
    // Also when it failed: the cleanup of the test cannot remove a file that is held.
    await readable();
  }
  editor.receiver.scan();
  await until("the debug session", () => editor.started.length > 0);
  assert.equal(editor.started[0].configuration.atcSession, ID);
  assert.equal(ADAPTER === "gdb", editor.started[0].configuration.program.endsWith("main.exe"));
});
