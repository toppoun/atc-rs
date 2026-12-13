//! Windows: access lists, `LockFileEx`, and process handles. Nothing here starts or ends a
//! process. Job objects, named pipes, the adapter host, and the confirmation that everything is
//! gone are still missing, so no session can be started yet.

pub(in crate::debugger) mod access;
pub(in crate::debugger) mod lock;
pub(in crate::debugger) mod process;

#[cfg(test)]
mod test_support {
    use std::io::{BufRead as _, BufReader, Write as _};
    use std::process::{Child, ChildStdout, Command, Stdio};
    use std::time::{Duration, Instant};

    /// Another process of the test program, which runs one ignored test. It is expected to end
    /// when its standard input does, so it does not outlive the test that started it.
    pub(super) struct Helper {
        pub(super) child: Child,
        output: BufReader<ChildStdout>,
    }

    impl Helper {
        /// `module` is the `module_path!()` of the helper.
        pub(super) fn command(module: &str, name: &str) -> Command {
            let (_, module) = module.split_once("::").unwrap();
            let mut command = Command::new(std::env::current_exe().unwrap());
            command
                .args(["--exact", &format!("{module}::{name}")])
                .args(["--ignored", "--nocapture"]);
            command
        }

        pub(super) fn start(command: &mut Command) -> Self {
            let mut child = command
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let output = BufReader::new(child.stdout.take().unwrap());
            Self { child, output }
        }

        pub(super) fn tell(&mut self, line: &str) {
            writeln!(self.child.stdin.as_ref().unwrap(), "{line}").unwrap();
        }

        /// Waits for a line with `marker` and returns what follows it. The test program writes
        /// its own text around it, also on the same line.
        pub(super) fn expect(&mut self, marker: &str) -> String {
            let mut line = String::new();
            loop {
                line.clear();
                assert_ne!(
                    self.output.read_line(&mut line).unwrap(),
                    0,
                    "the helper ended before it wrote {marker:?}"
                );
                if let Some((_, rest)) = line.split_once(marker) {
                    return rest.trim().to_owned();
                }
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

    /// Whether `condition` becomes true within `limit`.
    pub(super) fn wait_until(limit: Duration, mut condition: impl FnMut() -> bool) -> bool {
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
