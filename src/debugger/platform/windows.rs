//! Windows: access lists, `LockFileEx`, process handles, job objects, and named pipes (`pipe` for
//! the output of a run, `values_pipe` for the variables that GDB reads); the accounts
//! that processes run with, the ledgers that prove that every process of a job has ended, the
//! adapter host, and what the owner and a later atc conclude about what is left of a session
//! (`reclaim`). The debug adapter, GDB, is in `adapter`.

pub(in crate::debugger) mod access;
pub(in crate::debugger) mod account;
pub(in crate::debugger) mod host;
pub(in crate::debugger) mod job;
pub(in crate::debugger) mod ledger;
pub(in crate::debugger) mod lock;
pub(in crate::debugger) mod pipe;
pub(in crate::debugger) mod process;
pub(in crate::debugger) mod reclaim;
pub(in crate::debugger) mod spawn;
pub(in crate::debugger) mod tool_path;
pub(in crate::debugger) mod values_pipe;

#[cfg(test)]
pub(in crate::debugger) mod test_support {
    use std::io::{BufRead, BufReader, PipeReader, PipeWriter, Write as _};
    use std::os::windows::io::{AsHandle as _, FromRawHandle as _, OwnedHandle};
    use std::path::{Path, PathBuf};
    use std::process::{Child, ChildStdout, Command, Stdio};
    use std::time::{Duration, Instant};

    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_ALL_ACCESS};

    use super::job::Job;
    use super::process::Process;
    use super::spawn::{Launch, Suspended};

    /// Another process of the test program, which runs one ignored test. It is expected to end
    /// when its standard input does, so it does not outlive the test that started it.
    pub(in crate::debugger) struct Helper {
        pub(in crate::debugger) child: Child,
        output: BufReader<ChildStdout>,
    }

    impl Helper {
        /// `module` is the `module_path!()` of the helper.
        pub(in crate::debugger) fn command(module: &str, name: &str) -> Command {
            let (_, module) = module.split_once("::").unwrap();
            let mut command = Command::new(std::env::current_exe().unwrap());
            command
                .args(["--exact", &format!("{module}::{name}")])
                .args(["--ignored", "--nocapture"]);
            command
        }

        pub(in crate::debugger) fn start(command: &mut Command) -> Self {
            let mut child = command
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let output = BufReader::new(child.stdout.take().unwrap());
            Self { child, output }
        }

        pub(in crate::debugger) fn tell(&mut self, line: &str) {
            writeln!(self.child.stdin.as_ref().unwrap(), "{line}").unwrap();
        }

        /// Waits for a line with `marker` and returns what follows it. The test program writes
        /// its own text around it, also on the same line.
        pub(in crate::debugger) fn expect(&mut self, marker: &str) -> String {
            expect(&mut self.output, marker)
        }
    }

    fn expect(output: &mut impl BufRead, marker: &str) -> String {
        let mut line = String::new();
        loop {
            line.clear();
            assert_ne!(
                output.read_line(&mut line).unwrap(),
                0,
                "the helper ended before it wrote {marker:?}"
            );
            if let Some((_, rest)) = line.split_once(marker) {
                return rest.trim().to_owned();
            }
        }
    }

    impl Drop for Helper {
        fn drop(&mut self) {
            self.child.stdin.take();
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    /// A program that the production code starts in a job. Only the job ends it.
    pub(in crate::debugger) struct Member {
        pub(in crate::debugger) process: Process,
        input: PipeWriter,
        output: BufReader<PipeReader>,
    }

    impl Member {
        pub(in crate::debugger) fn start(job: &Job, command: &Command) -> Self {
            let (suspended, member) = Self::suspended(job, command);
            suspended.resume().unwrap();
            member
        }

        /// The standard streams of `command` are not used: this has both ends of them.
        pub(in crate::debugger) fn suspended(job: &Job, command: &Command) -> (Suspended, Self) {
            let (stdin, input) = std::io::pipe().unwrap();
            let (output, stdout) = std::io::pipe().unwrap();
            let arguments = command.get_args().map(Into::into).collect::<Vec<_>>();
            let environment = command
                .get_envs()
                .map(|(name, value)| (name.into(), value.unwrap().into()))
                .collect::<Vec<_>>();
            let stderr = std::io::stderr();
            let launch = Launch {
                program: Path::new(command.get_program()),
                arguments: &arguments,
                directory: &std::env::temp_dir(),
                environment: &environment,
                stdin: stdin.as_handle(),
                stdout: stdout.as_handle(),
                stderr: stderr.as_handle(),
            };
            let suspended = Suspended::create(job, &launch).unwrap();
            let member = Self {
                process: suspended.process().unwrap(),
                input,
                output: BufReader::new(output),
            };
            (suspended, member)
        }

        /// [`Process`] has no right to change the process, which some tests have to do.
        pub(in crate::debugger) fn with_every_right(&self) -> OwnedHandle {
            let number = u32::try_from(self.process.id().pid).unwrap();
            // SAFETY: plain system call. A successful one returns an owned handle.
            unsafe {
                let handle = OpenProcess(PROCESS_ALL_ACCESS, 0, number);
                assert!(!handle.is_null());
                OwnedHandle::from_raw_handle(handle)
            }
        }

        pub(in crate::debugger) fn tell(&mut self, line: &str) {
            writeln!(self.input, "{line}").unwrap();
        }

        pub(in crate::debugger) fn expect(&mut self, marker: &str) -> String {
            expect(&mut self.output, marker)
        }
    }

    pub(in crate::debugger) fn system_program(name: &str) -> PathBuf {
        let root = std::env::var_os("SystemRoot").unwrap();
        Path::new(&root).join("System32").join(name)
    }

    fn silent(program: &str, arguments: &[&str]) -> Command {
        let mut command = Command::new(system_program(program));
        command
            .args(arguments)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        command
    }

    /// A program of the system that runs for a minute unless it is ended, and does nothing.
    pub(in crate::debugger) fn idle_program() -> Command {
        silent("ping.exe", &["-n", "60", "127.0.0.1"])
    }

    /// The same one as the child of another program.
    pub(in crate::debugger) fn idle_child() -> Command {
        silent("cmd.exe", &["/d", "/c", "ping -n 60 127.0.0.1 > nul"])
    }

    /// A process of this user that nobody may look at makes the end of every job unclear, since it may
    /// be a member that was told to end. Tests that make one take this exclusively, and tests that
    /// expect an end to be confirmed take it shared.
    static HIDING: std::sync::RwLock<()> = std::sync::RwLock::new(());

    pub(in crate::debugger) fn quiet() -> std::sync::RwLockReadGuard<'static, ()> {
        HIDING
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(in crate::debugger) fn hiding() -> std::sync::RwLockWriteGuard<'static, ()> {
        HIDING
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Whether `condition` becomes true within `limit`.
    pub(in crate::debugger) fn wait_until(
        limit: Duration,
        mut condition: impl FnMut() -> bool,
    ) -> bool {
        let deadline = Instant::now() + limit;
        loop {
            if condition() {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}
