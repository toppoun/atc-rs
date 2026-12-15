"use strict";

const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const { test } = require("node:test");

const adapters = require("../lib/adapters");
const protocol = require("../lib/protocol");
const { ADAPTER, ID, WINDOWS, setUp, unreadable, until } = require("../test-support/editor");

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
    { start: 1, event: "exited", restarts: 1, exitCode: 3 },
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
    { start: 1, event: "disconnecting" },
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
    { start: 2, event: "disconnecting" },
    { start: 2, event: "ended" },
  ]);
  assert.equal(editor.receiver.sessions.size, 0);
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
