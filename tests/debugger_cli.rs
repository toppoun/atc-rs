//! `atc debugger` up to the point where an editor is needed. What happens afterwards needs
//! a real debugger: see `tools/debugger-check`.

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};

struct Fixture {
    temp: tempfile::TempDir,
    contest: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let contest = temp.path().join("work 日本語").join("abc123");
        fs::create_dir_all(contest.join(".atc")).unwrap();
        fs::create_dir_all(contest.join("tests/A")).unwrap();
        fs::write(
            contest.join(".atc/contest.toml"),
            concat!(
                "version = 1\ncontest_id = \"abc123\"\n",
                "[[problems]]\nindex = \"A\"\ntitle = \"A\"\ntask_id = \"abc123_a\"\n",
                "url = \"https://atcoder.jp/contests/abc123/tasks/abc123_a\"\nsample_count = 1\n",
            ),
        )
        .unwrap();
        fs::write(contest.join("tests/A/sample-1.in"), "42\n").unwrap();
        fs::write(contest.join("tests/A/sample-1.out"), "42\n").unwrap();
        fs::write(contest.join("A.cpp"), "int main() {}\n").unwrap();
        fs::write(contest.join("A.py"), "print(1)\n").unwrap();
        Self { temp, contest }
    }

    fn debugger(&self, arguments: &[&str]) -> Output {
        let temp = self.temp.path();
        Command::new(env!("CARGO_BIN_EXE_atc"))
            .arg("debugger")
            .args(arguments)
            .current_dir(&self.contest)
            .env("HOME", temp)
            .env("USERPROFILE", temp)
            .env("APPDATA", temp.join("config"))
            .env("LOCALAPPDATA", temp.join("state"))
            .env("XDG_CONFIG_HOME", temp.join("config"))
            .env("XDG_CACHE_HOME", temp.join("cache"))
            .env("XDG_STATE_HOME", temp.join("state"))
            .output()
            .unwrap()
    }

    fn failure(&self, arguments: &[&str]) -> String {
        let output = self.debugger(arguments);
        assert_eq!(output.status.code(), Some(1), "{arguments:?}");
        assert!(output.stdout.is_empty());
        String::from_utf8(output.stderr).unwrap()
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
#[test]
fn other_systems_say_that_there_is_no_debugger_and_create_nothing() {
    let fixture = Fixture::new();
    let error = fixture.failure(&["start", "A", "--sample", "1"]);
    assert!(
        error.contains("available only on macOS and Windows"),
        "{error}"
    );
    assert!(!fixture.temp.path().join("state").exists());
}

/// macOS and Windows check the target the same way, before anything is created.
#[cfg(any(target_os = "macos", windows))]
#[test]
fn wrong_targets_are_refused_before_anything_is_created() {
    let fixture = Fixture::new();
    for (arguments, expected) in [
        (&["start", "Z", "--sample", "1"][..], "problem not found"),
        (
            &["start", "A", "--sample", "2"],
            "has no sample 2 (samples: 1 to 1)",
        ),
        (
            &["start", "A", "--sample", "1", "--source", "A.2.cpp"],
            "source file not found",
        ),
        (
            &["start", "A", "--sample", "1", "--source", "A.py"],
            "only C++",
        ),
        (
            &["start", "A", "--sample", "1", "--source", "../abc123/A.cpp"],
            "not the file name of a source",
        ),
    ] {
        let error = fixture.failure(arguments);
        assert!(error.contains(expected), "{arguments:?}: {error}");
    }
    assert!(!fixture.temp.path().join("state").exists());
}

/// Windows debugs C++ with GDB, which cannot use the path of this contest (outside ASCII). The
/// start is refused with the reason and what to do before the state directory, a session, or a
/// program exists (DBG1_WINDOWS_SPEC.md 7.1, 7.2). No GDB is needed for this.
#[cfg(windows)]
#[test]
fn a_contest_that_gdb_cannot_use_is_refused_before_anything_is_created() {
    let fixture = Fixture::new();
    let error = fixture.failure(&["start", "A", "--sample", "1"]);
    for part in [
        "the debugger cannot use the contest directory",
        "characters outside ASCII",
        "Every other atc command works where it is",
    ] {
        assert!(error.contains(part), "{error}");
    }
    assert!(!error.contains(r"\\?\"), "{error}");
    assert!(!fixture.temp.path().join("state").exists());
    assert!(!fixture.contest.join("A.exe").exists());
}

/// The extension on Windows takes the state directory from atc, which makes and checks it as every
/// command of the debugger does, and names it in the form that GDB gets (DBG1_WINDOWS_SPEC.md 8.1).
#[cfg(windows)]
#[test]
fn the_state_directory_is_made_checked_and_reported_for_the_extension() {
    let fixture = Fixture::new();
    let answer = |output: Output| -> serde_json::Value {
        assert!(output.status.success(), "{output:?}");
        serde_json::from_slice(&output.stdout).unwrap()
    };
    let first = answer(fixture.debugger(&["state"]));
    assert_eq!(first["status"], "ready", "{first}");
    assert_eq!(first["protocol"], 2);
    let directory = PathBuf::from(first["directory"].as_str().unwrap());
    let canonical = fs::canonicalize(fixture.temp.path().join(r"state\atc\debugger")).unwrap();
    assert_eq!(
        directory.to_str().unwrap(),
        canonical.to_str().unwrap().strip_prefix(r"\\?\").unwrap()
    );
    for name in ["editors", "requests", "sessions"] {
        assert!(directory.join(name).is_dir(), "{name}");
    }
    // The same place again, checked and not made anew.
    assert_eq!(answer(fixture.debugger(&["state"])), first);

    // A place that GDB cannot use is refused with the reason, as a start would be.
    let japanese = fixture.temp.path().join("状態");
    let output = Command::new(env!("CARGO_BIN_EXE_atc"))
        .args(["debugger", "state"])
        .env("LOCALAPPDATA", &japanese)
        .output()
        .unwrap();
    let refused = answer(output);
    assert_eq!(refused["status"], "rejected", "{refused}");
    assert!(
        refused["message"].as_str().unwrap().contains("ASCII"),
        "{refused}"
    );

    // A link in place of the directory is not followed: the answer is a refusal.
    let other = fixture.temp.path().join("other");
    fs::create_dir(&other).unwrap();
    let place = fixture.temp.path().join(r"state\atc\debugger\sessions");
    fs::remove_dir(&place).unwrap();
    let made = Command::new("cmd")
        .args(["/c", "mklink", "/J"])
        .args([&place, &other])
        .output()
        .unwrap();
    assert!(made.status.success(), "{made:?}");
    let refused = answer(fixture.debugger(&["state"]));
    assert_eq!(refused["status"], "rejected", "{refused}");
    assert!(fs::read_dir(&other).unwrap().next().is_none());
}

#[cfg(target_os = "macos")]
mod macos {
    use super::*;

    /// The developer tools are only looked for when a session is started, and their absence
    /// is told apart from a missing extension.
    #[test]
    fn missing_developer_tools_and_a_missing_extension_are_explained() {
        let fixture = Fixture::new();
        let error = fixture.failure(&["start", "A", "--sample", "1"]);
        assert!(
            error.contains("extension for VS Code was not found") || error.contains("lldb-dap"),
            "{error}"
        );
        assert!(!fixture.contest.join("A").exists());
    }

    #[test]
    fn internal_commands_accept_only_well_formed_identifiers() {
        let fixture = Fixture::new();
        let session = "0123456789abcdef0123456789abcdef";
        for arguments in [
            &["check", "--session", "../../etc"][..],
            &[
                "adapter-host",
                "--session",
                "x",
                "--instance",
                "a",
                "--start",
                "1",
            ],
            &[
                "adapter-host",
                "--session",
                session,
                "--instance",
                "../a",
                "--start",
                "1",
            ],
        ] {
            let error = fixture.failure(arguments);
            assert!(error.contains("invalid"), "{arguments:?}: {error}");
        }
        let output = fixture.debugger(&["check", "--session", session]);
        assert!(output.status.success());
        let answer: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(answer["status"], "rejected");
        assert_eq!(answer["protocol"], 2);
        let error = fixture.failure(&[
            "adapter-host",
            "--session",
            session,
            "--instance",
            "window-1",
            "--start",
            "1",
        ]);
        assert!(!error.is_empty());
        // The extension on macOS finds the state itself; atc names the same place.
        let output = fixture.debugger(&["state"]);
        assert!(output.status.success());
        let answer: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(answer["status"], "ready", "{answer}");
        assert_eq!(
            PathBuf::from(answer["directory"].as_str().unwrap()),
            fixture.temp.path().join("state/atc/debugger")
        );
        // The editor counts the adapters of a session from 1. Anything else is a usage error,
        // which has its own exit code.
        let output = fixture.debugger(&[
            "adapter-host",
            "--session",
            session,
            "--instance",
            "window-1",
            "--start",
            "0",
        ]);
        let error = String::from_utf8(output.stderr).unwrap();
        assert_eq!(output.status.code(), Some(2), "{error}");
        assert!(error.contains("--start"), "{error}");
    }

    /// A program with a child, as the launch hook starts it: the leader of its own group.
    /// This process takes the places of the debug server and the debug adapter.
    struct Guarded {
        fixture: Fixture,
        owner: fs::File,
        program: std::process::Child,
        guard: std::process::Child,
    }

    impl Guarded {
        fn new() -> Self {
            use std::io::{BufRead as _, BufReader};
            use std::os::fd::AsRawFd as _;
            use std::os::unix::fs::DirBuilderExt as _;
            use std::os::unix::process::CommandExt as _;

            let fixture = Fixture::new();
            let session = "0123456789abcdef0123456789abcdef";
            let state = fixture.temp.path().join("state/atc/debugger");
            let directory = state.join("sessions").join(session);
            for name in ["replies", "status", "adapters", "gen", "io", "program"] {
                fs::DirBuilder::new()
                    .recursive(true)
                    .mode(0o700)
                    .create(directory.join(name))
                    .unwrap();
            }
            let owner = fs::File::create(directory.join("owner.lock")).unwrap();
            // SAFETY: plain system call on an open descriptor.
            assert_eq!(unsafe { libc::flock(owner.as_raw_fd(), libc::LOCK_EX) }, 0);

            let program = Command::new("/bin/sh")
                .args(["-c", "/bin/sleep 60 & exec /bin/sleep 60"])
                .process_group(0)
                .spawn()
                .unwrap();
            let pid = program.id().to_string();
            let (seconds, microseconds) = start_time(program.id() as i32);
            let mut guard = Command::new(env!("CARGO_BIN_EXE_atc"))
                .args(["debugger", "group-guard", "--session", session])
                .args(["--generation", "1", "--nonce", session, "--pid", &pid])
                .args(["--start-seconds", &seconds.to_string()])
                .args(["--start-microseconds", &microseconds.to_string()])
                .env("XDG_STATE_HOME", fixture.temp.path().join("state"))
                .stdout(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            let mut line = String::new();
            BufReader::new(guard.stdout.take().unwrap())
                .read_line(&mut line)
                .unwrap();
            assert_eq!(line, "ready\n");
            assert!(directory.join("gen/1.guard.json").exists());
            Self {
                fixture,
                owner,
                program,
                guard,
            }
        }

        /// The members of the group that are copies of `atc`.
        fn guards(&self) -> Vec<i32> {
            let output = Command::new("/bin/ps")
                .args(["-axo", "pid=,pgid=,comm="])
                .output()
                .unwrap();
            String::from_utf8_lossy(&output.stdout)
                .lines()
                .filter_map(|line| {
                    let mut fields = line.split_whitespace();
                    let pid = fields.next()?.parse().ok()?;
                    let group = fields.next()?.parse::<u32>().ok()?;
                    (group == self.program.id() && line.ends_with("/atc")).then_some(pid)
                })
                .collect()
        }

        fn expect_the_group_to_end(mut self) {
            use std::os::unix::process::ExitStatusExt as _;

            assert_eq!(self.program.wait().unwrap().signal(), Some(libc::SIGKILL));
            self.guard.wait().unwrap();
            let group = self.program.id() as i32;
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            // SAFETY: signal 0 checks for existence and delivers nothing.
            while unsafe { libc::kill(-group, 0) } == 0 {
                assert!(std::time::Instant::now() < deadline, "something is left");
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            drop(self.fixture);
        }
    }

    fn start_time(pid: i32) -> (u64, u64) {
        // SAFETY: a zeroed proc_bsdinfo is valid, and the kernel writes at most `size` bytes.
        unsafe {
            let mut info: libc::proc_bsdinfo = std::mem::zeroed();
            let size = size_of::<libc::proc_bsdinfo>() as libc::c_int;
            let written =
                libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0, (&raw mut info).cast(), size);
            assert_eq!(written, size);
            (info.pbi_start_tvsec, info.pbi_start_tvusec)
        }
    }

    #[test]
    fn the_group_of_a_program_ends_when_either_half_of_its_guard_is_killed() {
        for half in [0, 1] {
            let guarded = Guarded::new();
            let mut guards = guarded.guards();
            assert_eq!(guards.len(), 2, "{guards:?}");
            let first = guarded.guard.id() as i32;
            guards.sort_by_key(|&pid| pid != first);
            let files = guarded
                .fixture
                .temp
                .path()
                .join("state/atc/debugger/sessions/0123456789abcdef0123456789abcdef/gen");
            assert!(!files.join("1.unguarded.json").exists());
            // SAFETY: plain system call. Both were started by this test and are not reaped:
            // the first is a child of this process, and the second one a child of the first.
            assert_eq!(unsafe { libc::kill(guards[half], libc::SIGKILL) }, 0);
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while !files.join("1.unguarded.json").exists() {
                assert!(std::time::Instant::now() < deadline, "nothing tells why");
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            guarded.expect_the_group_to_end();
        }
    }

    #[test]
    fn the_group_of_a_program_ends_with_the_owner_also_while_one_guard_is_halted() {
        let mut guarded = Guarded::new();
        // SAFETY: plain system call. The process is a child that was not waited for.
        assert_eq!(
            unsafe { libc::kill(guarded.guard.id() as i32, libc::SIGSTOP) },
            0
        );
        guarded.owner = fs::File::open("/dev/null").unwrap();
        guarded.expect_the_group_to_end();
    }
}
