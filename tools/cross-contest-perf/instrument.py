"""Build a disposable, instrumented copy of the atc sources for Cross-Contest Watch timing.

Usage (repository root):
    python -I tools/cross-contest-perf/instrument.py --source <tree> --out <dir> --name <binary>
    cargo build --locked --release --manifest-path <dir>/Cargo.toml --target-dir target

<tree> is a checkout or `git archive` of the revision to measure. Edits are anchored to
source text and assert their match counts, so a renamed function fails loudly here rather
than silently dropping a metric. Entries marked optional exist only in some revisions.

The binary records nothing unless ATC_PHASE8B_TRACE/ATC_PHASE8B_TAG (span counters from
Contest confirmation to the first draw) or ATC_PHASE8B_RUNTIME (timestamped events) are set.
"""
import argparse
from pathlib import Path
import re
import shutil

args = argparse.ArgumentParser()
args.add_argument("--source", type=Path, required=True)
args.add_argument("--out", type=Path, required=True)
args.add_argument("--name", required=True)
args = args.parse_args()
HERE = Path(__file__).resolve().parent
COPY = args.out
COPY.mkdir(parents=True, exist_ok=True)
for path in ("Cargo.lock", "Cargo.toml", "README.md"):
    shutil.copy2(args.source / path, COPY / path)
for path in ("src", "assets", "fixtures", ".cargo"):
    if (args.source / path).exists():
        shutil.copytree(args.source / path, COPY / path, dirs_exist_ok=True)
manifest = COPY / "Cargo.toml"
text = manifest.read_text()
assert text.count('name = "atc"\npath') == 1, "binary target not found in Cargo.toml"
manifest.write_text(text.replace('name = "atc"\npath', f'name = "{args.name}"\npath'))
files = {}
names = {}


def read(file):
    if file not in files:
        files[file] = (COPY / "src" / file).read_text(encoding="utf-8")
    return files[file]


def edit(file, old, new, count=1, optional=False):
    content = read(file)
    if optional and content.count(old) == 0:
        return
    assert content.count(old) == count, (file, old, content.count(old))
    files[file] = content.replace(old, new)


def metric(name):
    return names.setdefault(name, len(names))


def span(name):
    return f"let _phase8b = crate::phase8b::Span::new({metric(name)});"


def measure(name, expression):
    return f"crate::phase8b::measure({metric(name)}, || {{ {expression} }})"


def expr(file, name, expression, count=1):
    edit(file, expression, measure(name, expression), count)


def fn(file, function, name, count=1, optional=False):
    content, found = re.subn(rf"(\bfn {function}(?:<[^\n]*>)?\([^{{]*?\{{)",
                            lambda match: match[0] + "\n        " + span(name), read(file))
    if optional and found == 0:
        return
    assert found == count, (file, function, found)
    files[file] = content


UI = "tui/mod.rs"
TUI = "commands/watch_tui.rs"
WATCH = "commands/workspace_watch.rs"
WS = "workspace.rs"
SF = "safe_file.rs"
DIAG = "workspace/diagnosis.rs"
edit("main.rs", "mod app_context;", "mod app_context;\nmod phase8b;")
edit(UI, "if !self.refresh_resolution_for_confirmation(normalize) {",
     "crate::phase8b::begin();\n                if !self.refresh_resolution_for_confirmation(normalize) {")
edit(UI, "    let mut app = WatchApp::new_with_run_generation(\n        stress_setup.contest,",
     f"    let startup_app = crate::phase8b::Span::new({metric('watch_app_create')});\n"
     "    let mut app = WatchApp::new_with_run_generation(\n        stress_setup.contest,")
edit(UI, "    let mut contest_switch = ContestSwitchController::new(\n        app_context,",
     "    let mut first_draw = true;\n    drop(startup_app);\n"
     "    let mut contest_switch = ContestSwitchController::new(\n        app_context,")
edit(UI, "            terminal.draw(|frame| {\n                next_render_info",
     f"            let draw_probe = first_draw.then(|| crate::phase8b::Span::new({metric('first_draw')}));\n"
     "            terminal.draw(|frame| {\n                next_render_info")
edit(UI, "            render_info = next_render_info;",
     "            drop(draw_probe);\n            render_info = next_render_info;")
edit(UI, "            terminal.retry_high_res_after_redraw(resize_pending)?;",
     "            terminal.retry_high_res_after_redraw(resize_pending)?;\n"
     '            if first_draw {\n                first_draw = false;\n'
     '                crate::phase8b::finish();\n                crate::phase8b::runtime("drawn");\n'
     "            }")
for file, function, name, variants in [
    (TUI, "resolve_contest_open", "confirm_resolve_display_target", 1),
    (TUI, "prepare_workspace_contest_entry_with", "prepare_display_background", 1),
    (TUI, "finalize_prepared_contest_entry_with_hook", "finalize_route", 1),
    (TUI, "start_entry_with_hook", "session_start", 1),
    (TUI, "start_watcher", "local_watcher_start", 1),
    (TUI, "switch_to_prepared_contest", "switch_session", 1),
    (TUI, "load_watch_input", "load_display_input", 1),
    (TUI, "load_watch_data", "load_display_data", 1),
    ("commands/contest.rs", "inspect_contest_target", "inspect_display_target", 1),
    (WATCH, "start", "workspace_start_ui_wait", 2),
    (WATCH, "initialize", "workspace_initialize", 1),
    (WATCH, "update_registrations", "notify_registration_batch", 1),
    (WATCH, "add_contest", "add_contest", 1),
    (WATCH, "advance_recovery", "source_recovery_slice", 1),
    (WATCH, "attach_registration", "attach_ui_wait", 1),
    (WATCH, "open", "attach_validation", 1),
    ("commands/watch_source.rs", "build_watched_sources", "source_index_paths", 1),
    ("commands/watch_worker.rs", "start_workspace", "run_worker_start", 1),
    ("commands/watch_worker.rs", "register_shared", "run_generation_register", 1),
    ("commands/watch_worker.rs", "register_retained", "run_generation_register_off", 1),
    ("commands/attempt_executor.rs", "from_watch_route", "run_context_create", 1),
    ("commands/attempt_executor.rs", "new", "run_context_create_off", 2),
    ("watcher.rs", "register", "notify_register_one", 1),
    ("workspace/batch.rs", "scan_watch", "workspace_discovery", 1),
    ("workspace/batch.rs", "inspect_entry", "discovery_owner", 1),
    (DIAG, "diagnose_watch_contest", "diagnose_owner", 1),
    (WS, "watch_manifest_stamp", "manifest_attribute_poll", 1),
    (WS, "inspect_contest_metadata_text", "manifest_parse_health", 1),
    (WS, "parse_contest_metadata", "manifest_parse_contest", 1),
    (WS, "test_manifest_snapshot", "manifest_snapshot", 1),
    (WS, "watched_source_stamp", "source_stamp", 1),
    (WS, "open_watched_source_parent", "source_parent_and_spelling", 1),
    (WS, "open_contest_destination_nofollow", "dir_open_validate_path", 3),
    (WS, "open_managed_directory", "dir_open_validate_child", 1),
    (WS, "opened_directory_identity", "dir_identity_total", 3),
    (SF, "open_file_nofollow_at", "regular_open_nofollow", 1),
    (SF, "hash_reader", "source_read_and_sha256", 1),
    (SF, "read_bounded_regular_bytes", "bounded_regular_read", 1),
    (SF, "validate_regular_utf8_at", "sample_utf8_validate", 1),
]:
    fn(file, function, name, variants)
# P1 and later: the contest-level sample check deferred from watch registration.
fn(DIAG, "verify_watch_samples", "deferred_sample_check", 1, optional=True)
# P4C and later: one sample read per view preparation step, reused by the attachment.
fn(WS, "check_contest_samples", "view_sample_check", 1, optional=True)
fn("commands/contest.rs", "inspect_contest_view_target", "inspect_view_target", 1, optional=True)
fn(TUI, "load_watch_input_checked", "load_display_input", 1, optional=True)
fn("commands/attempt_executor.rs", "accepts_checked_samples", "attach_reuse_check", 1,
   optional=True)
edit("commands/attempt_executor.rs",
     "        workspace::diagnosis::verify_watch_samples(\n",
     '        crate::phase8b::runtime("sample-check-begin");\n'
     "        let _end = Defer;\n"
     "        workspace::diagnosis::verify_watch_samples(\n", optional=True)
if "let _end = Defer;" in read("commands/attempt_executor.rs"):
    files["commands/attempt_executor.rs"] += (
        '\nstruct Defer;\n\nimpl Drop for Defer {\n    fn drop(&mut self) {\n'
        '        crate::phase8b::runtime("sample-check-end");\n    }\n}\n')
# Save -> Sample Test start: the attempt's RunStarted, then the samples it loaded.
edit("commands/attempt_executor.rs",
     "        message_tx\n            .send(Message::RunStarted {",
     '        crate::phase8b::runtime("run-started");\n'
     "        message_tx\n            .send(Message::RunStarted {")
edit("commands/test.rs",
     "    let (samples, snapshot) = workspace::load_test_samples(destination, contest_id, problem)?;\n",
     "    let (samples, snapshot) = workspace::load_test_samples(destination, contest_id, problem)?;\n"
     '    crate::phase8b::runtime("samples-loaded");\n')
for name, expression in [
    ("load_display_samples", "workspace::load_verified_samples(destination, problem)"),
    ("load_display_user_input", "crate::user_input::load_user_inputs(destination, &problem.index)"),
    ("prepare_resolve_route", "workspace::resolve_active_workspace_contest_path(root, &request.contest_id)"),
]:
    expr(TUI, name, expression)
# Saved Stress cases of a view preparation step: per problem before P4D, one batch from P4D.
edit(TUI, "crate::stress::load_saved_case_for_problem(destination, &contest.contest_id, problem)",
     measure("load_display_stress",
             "crate::stress::load_saved_case_for_problem(destination, &contest.contest_id, problem)"),
     optional=True)
fn("stress.rs", "load_saved_cases_for_view", "load_display_stress", 1, optional=True)

edit(WATCH, "fn reconcile(&mut self, backend_error: Option<&str>) -> io::Result<()> {",
     "fn reconcile(&mut self, backend_error: Option<&str>) -> io::Result<()> {\n        "
     + span("workspace_reconcile"))
edit(WATCH, "                let _ = ready.send(",
     f"                let ready_probe = crate::phase8b::Span::new({metric('ready_channel_send')});\n"
     "                let _ = ready.send(")
edit(WATCH, "                let result = initial.and_then",
     "                drop(ready_probe);\n                let result = initial.and_then")
# Before P2 only: Windows reads every source again before Ready.
edit(WATCH, "            self.recovery_requested = true;\n            while self.has_recovery_work()",
     "            " + span("initial_reconcile_sources") +
     "\n            self.recovery_requested = true;\n            while self.has_recovery_work()",
     optional=True)
# P2 and later read the baselines in one pass after the registrations.
fn(WATCH, "take_baselines", "baseline_pass", 1, optional=True)
# P4A and later: background initialization in slices on the watcher thread, the opened
# contest first. The events give the slice durations and the end of the initialization.
fn(WATCH, "index_pending", "index_pending", 1, optional=True)
fn(WATCH, "take_baselines_of", "opened_contest_baselines", 1, optional=True)
edit(WATCH, "        let deadline = Instant::now() + INIT_SLICE_TIME;",
     '        crate::phase8b::runtime("init-slice-begin");\n'
     "        let deadline = Instant::now() + INIT_SLICE_TIME;", optional=True)
edit(WATCH, "        self.finish_initialization_if_done();\n        self.publish_progress();\n    }",
     '        crate::phase8b::runtime("init-slice-end");\n'
     "        self.finish_initialization_if_done();\n        self.publish_progress();\n    }",
     optional=True)
edit(WATCH, "        if std::mem::take(&mut self.initializing) {",
     "        if std::mem::take(&mut self.initializing) {\n"
     '            crate::phase8b::runtime("init-complete");', optional=True)
# P4B: watch thread turns of 5 ms or more (occupancy), and saves that reserve their order
# before a sample check on the verifier thread (absent before P4B).
edit(WATCH, "            self.run_turn(command.take(), &mut periodic, &mut manifest_poll)?;",
     "            let turn_begin = Instant::now();\n"
     "            self.run_turn(command.take(), &mut periodic, &mut manifest_poll)?;\n"
     "            let turn = turn_begin.elapsed();\n"
     "            if turn >= Duration::from_millis(5) {\n"
     '                crate::phase8b::runtime(&format!("turn-us-{}", turn.as_micros()));\n'
     "            }")
edit(WATCH, "        self.admissions.push_back(Admission {",
     '        crate::phase8b::runtime("save-reserved");\n'
     "        self.admissions.push_back(Admission {", optional=True)
edit(WATCH, "        self.admissions.push_back(admission);",
     '        crate::phase8b::runtime("save-reserved");\n'
     "        self.admissions.push_back(admission);", optional=True)
before_p2 = "fn take_baselines" not in read(WATCH)
for old, expression in [
    ("let stamp = context.source_stamp(&source.path).unwrap_or(None);", "context.source_stamp(&source.path)"),
    ("let stamp = context.source_stamp(&source).unwrap_or(None);", "context.source_stamp(&source)"),
]:
    edit(WATCH, old, "let stamp = " + measure("baseline_fingerprint", expression) + ".unwrap_or(None);",
         optional=True)
assert "baseline_fingerprint" in names, "baseline fingerprint not found"
inserted = "observed.join(name)," if before_p2 else "observed,"
edit(WATCH, "            self.sources.insert(\n                " + inserted,
     "            " + span("source_index_insert") + "\n            self.sources.insert(\n                " + inserted)
edit(WATCH, "        if now >= *periodic {\n            self.reconcile(None)?;",
     '        if now >= *periodic {\n            let profile_periodic = crate::phase8b::runtime_enabled();\n'
     '            if profile_periodic { crate::phase8b::begin(); }\n'
     '            crate::phase8b::runtime("layout-begin");\n'
     '            self.reconcile(None)?;\n            crate::phase8b::runtime("layout-end");\n'
     '            if profile_periodic { crate::phase8b::finish(); }')
edit(WATCH, "        let mut pass = match self.recovery.take() {",
     '        let probe_pass = matches!(event, SourceEvent::Recovery) && crate::phase8b::runtime_enabled();\n'
     '        if probe_pass && self.has_recovery_work() && self.recovery.is_none() {\n'
     '            crate::phase8b::runtime("sources-begin");\n        }\n'
     '        let mut pass = match self.recovery.take() {')
edit(WATCH, "            self.recovery = Some(pass);\n        }",
     '            self.recovery = Some(pass);\n        } else if probe_pass {\n'
     '            crate::phase8b::runtime("sources-end");\n        }')
edit("commands/watch_worker.rs", "            entry.results.admitted(&request, sample_count);\n            if cancel_active {",
     '            entry.results.admitted(&request, sample_count);\n'
     '            crate::phase8b::runtime("accepted");\n            if cancel_active {')
edit(WS, ".custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)\n        .open(destination)?;",
     ".custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)\n        .open(destination)\n    })?;")
edit(WS, "    let file = OpenOptions::new()\n        .read(true)\n        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)",
     f"    let file = crate::phase8b::measure({metric('dir_handle_acquire_path')}, || {{\n"
     "        OpenOptions::new()\n        .read(true)\n        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)")
expr(WS, "dir_handle_acquire_child", "parent.open_dir_nofollow(name)")
for name, expression in [
    ("manifest_read_path", "parse_contest_metadata(&fs::read_to_string(&path)?)"),
    ("manifest_read_path", "inspect_contest_metadata_text(&fs::read_to_string(&path)?)"),
]:
    old = "fs::read_to_string(&path)"
    edit(WS, expression, expression.replace(old, measure(name, old)))
if "fn read_manifest<T>" in read(DIAG):
    expr(DIAG, "manifest_read_bounded", "read(&marker, name, &path, MAX_CONTEST_METADATA_BYTES)")
else:
    expr(DIAG, "manifest_read_bounded", "safe_file::read_bounded_regular_text_at(&marker, name, &path, MAX_CONTEST_METADATA_BYTES)")
edit(WS, "let manifest = fs::symlink_metadata(marker.join(\"contest.toml\")).ok()?;",
     "let manifest = " + measure("attributes_query", "fs::symlink_metadata(marker.join(\"contest.toml\"))") + ".ok()?;")
for file in (WS, "workspace/batch.rs", DIAG, SF, "user_input.rs", "stress.rs", "app_context.rs"):
    content = read(file)
    # The nested path form above is already measured. These expressions have no nested parentheses.
    content = re.sub(r"\b(?:fs::symlink_metadata|\w+\.(?:symlink_metadata|dir_metadata))\([^()]*\)",
                     lambda match: measure("attributes_query", match[0]), content)
    content = re.sub(r"\bfile\.metadata\(\)", lambda match: measure("attributes_query", match[0]), content)
    content = re.sub(r"\b(?:directory|problem_dir|tests|root|marker)\s*\.entries\(\)",
                     lambda match: measure("directory_listing_start", match[0]) +
                     f".map(|entries| crate::phase8b::Entries(Some(entries), {metric('directory_listing_next')}, {metric('directory_listing_close')}))",
                     content)
    files[file] = content
for file, content in files.items():
    (COPY / "src" / file).write_text(content, encoding="utf-8")
probe = (HERE / "probe.rs").read_text(encoding="utf-8")
(COPY / "src" / "phase8b.rs").write_text(
    probe.replace("@NAMES@", ", ".join(f'"{name}"' for name in names)).replace("@COUNT@", str(len(names))),
    encoding="utf-8")
