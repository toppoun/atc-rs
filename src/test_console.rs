//! A terminal of a test's own on Windows, with one test of this program in it. Closing it is what
//! Windows Terminal and VS Code do with a tab: the system tells the programs in it and ends them a
//! few seconds later.
//!
//! The program is in a job that only this holds, so it does not outlive the test, and nothing else
//! is ever ended.

use std::io::{PipeWriter, Read as _, Write as _};
use std::os::windows::ffi::OsStrExt as _;
use std::os::windows::io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle};
use std::path::Path;
use std::ptr::{null, null_mut};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{HANDLE, WAIT_OBJECT_0};
use windows_sys::Win32::System::Console::{COORD, ClosePseudoConsole, CreatePseudoConsole, HPCON};
use windows_sys::Win32::System::JobObjects::{
    CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JobObjectExtendedLimitInformation, SetInformationJobObject,
};
use windows_sys::Win32::System::Threading::{
    CreateProcessW, DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT,
    GetExitCodeProcess, InitializeProcThreadAttributeList, PROC_THREAD_ATTRIBUTE_JOB_LIST,
    PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE, PROCESS_INFORMATION, STARTF_USESTDHANDLES, STARTUPINFOEXW,
    UpdateProcThreadAttribute, WaitForSingleObject,
};

/// What Windows gives a program that it ends because of a notice (`STATUS_CONTROL_C_EXIT`).
pub(crate) const ENDED_BY_WINDOWS: u32 = 0xC000_013A;

const SIZE: COORD = COORD { X: 100, Y: 30 };

pub(crate) struct Window {
    /// `None` once it is closed.
    console: Option<HPCON>,
    closing: Option<JoinHandle<()>>,
    process: OwnedHandle,
    /// Ends the program when it is dropped.
    job: Option<OwnedHandle>,
    input: PipeWriter,
    /// Everything that was written to the screen.
    screen: Arc<Mutex<Vec<u8>>>,
}

impl Window {
    /// Runs the ignored test `name` of `module`, which is its `module_path!()`. The test finds
    /// `directory`, which also has what the two tell each other, with [`directory`].
    pub(crate) fn open(module: &str, name: &str, directory: &Path) -> Self {
        let (_, module) = module.split_once("::").unwrap();
        // One more filter for the test program, and it fits no test.
        let command = format!(
            "\"{}\" --exact {module}::{name} --ignored --nocapture --test-threads=1 \"{}\"",
            std::env::current_exe().unwrap().display(),
            directory.display()
        );
        let mut command = Path::new(&command)
            .as_os_str()
            .encode_wide()
            .chain([0])
            .collect::<Vec<_>>();
        let (console_input, input) = std::io::pipe().unwrap();
        let (mut output, console_output) = std::io::pipe().unwrap();
        let mut console = 0;
        // SAFETY: two open pipes, of which the console keeps copies, and a valid output.
        let made = unsafe {
            CreatePseudoConsole(
                SIZE,
                console_input.as_raw_handle(),
                console_output.as_raw_handle(),
                0,
                &mut console,
            )
        };
        assert_eq!(made, 0, "no console: {made:#x}");
        drop((console_input, console_output));
        let screen = Arc::new(Mutex::new(Vec::new()));
        let written = Arc::clone(&screen);
        // It has to be read, or the console waits. It ends with the console.
        std::thread::spawn(move || {
            let mut buffer = [0; 4096];
            while let Ok(count @ 1..) = output.read(&mut buffer) {
                written.lock().unwrap().extend_from_slice(&buffer[..count]);
            }
        });
        let job = job();
        let process = start(&mut command, console, &job);
        Self {
            console: Some(console),
            closing: None,
            process,
            job: Some(job),
            input,
            screen,
        }
    }

    pub(crate) fn type_in(&mut self, text: &str) {
        self.input.write_all(text.as_bytes()).unwrap();
    }

    /// Everything that was on the screen until now, with its control sequences.
    pub(crate) fn screen(&self) -> String {
        String::from_utf8_lossy(&self.screen.lock().unwrap()).into_owned()
    }

    /// Closes the terminal. Returns at once.
    pub(crate) fn close(&mut self) {
        let console = self.console.take().expect("the terminal is open");
        // Earlier versions of Windows return only once every program in it has ended.
        self.closing = Some(std::thread::spawn(move || {
            // SAFETY: a console that this made, closed once.
            unsafe { ClosePseudoConsole(console) }
        }));
    }

    /// The exit code of the program, if it ends within `limit`.
    pub(crate) fn exit_code(&self, limit: Duration) -> Option<u32> {
        let limit = u32::try_from(limit.as_millis()).unwrap();
        let mut code = 0;
        // SAFETY: an open handle to the process, and a valid output.
        unsafe {
            if WaitForSingleObject(self.process.as_raw_handle(), limit) != WAIT_OBJECT_0 {
                return None;
            }
            assert_ne!(
                GetExitCodeProcess(self.process.as_raw_handle(), &mut code),
                0
            );
        }
        Some(code)
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        // First, because the console may wait for its programs.
        drop(self.job.take());
        if self.console.is_some() {
            self.close();
        }
        if let Some(closing) = self.closing.take() {
            let _ = closing.join();
        }
    }
}

/// The directory that the test which runs in a [`Window`] was given.
pub(crate) fn directory() -> std::path::PathBuf {
    std::env::args_os().next_back().unwrap().into()
}

/// Waits until `poll` gives something.
#[track_caller]
pub(crate) fn until<T>(what: &str, mut poll: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if let Some(value) = poll() {
            return value;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// A job that ends its processes with its last handle.
fn job() -> OwnedHandle {
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    // SAFETY: plain system calls. A successful one returns an owned handle, and the limits have the
    // size that is told.
    unsafe {
        let job = CreateJobObjectW(null(), null());
        assert!(!job.is_null());
        let job = OwnedHandle::from_raw_handle(job);
        let set = SetInformationJobObject(
            job.as_raw_handle(),
            JobObjectExtendedLimitInformation,
            (&raw const limits).cast(),
            size_of_val(&limits) as u32,
        );
        assert_ne!(set, 0);
        job
    }
}

/// Starts `command` in `console` and in `job`, as a member from its first moment on.
fn start(command: &mut [u16], console: HPCON, job: &OwnedHandle) -> OwnedHandle {
    let jobs: [HANDLE; 1] = [job.as_raw_handle()];
    let mut size = 0;
    // SAFETY: without a list, this only reports the size of one.
    unsafe { InitializeProcThreadAttributeList(null_mut(), 2, 0, &mut size) };
    let mut list = vec![0_u64; size.div_ceil(size_of::<u64>())];
    let list = list.as_mut_ptr().cast();
    // Without standard handles, or the program would get those of this one.
    let mut startup = STARTUPINFOEXW::default();
    startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
    startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    startup.lpAttributeList = list;
    let mut made = PROCESS_INFORMATION::default();
    // SAFETY: the list has the size that the system asked for, and lives as long as what it refers
    // to. The console is given by its value, as the system wants it. Every other pointer refers to a
    // valid value, the command line ends with a zero, and the returned handles are owned.
    unsafe {
        assert_ne!(InitializeProcThreadAttributeList(list, 2, 0, &mut size), 0);
        for (attribute, value, size) in [
            (
                PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE,
                console as *const _,
                size_of::<HPCON>(),
            ),
            (
                PROC_THREAD_ATTRIBUTE_JOB_LIST,
                jobs.as_ptr().cast(),
                size_of_val(&jobs),
            ),
        ] {
            let set = UpdateProcThreadAttribute(
                list,
                0,
                attribute as usize,
                value,
                size,
                null_mut(),
                null(),
            );
            assert_ne!(set, 0, "{}", std::io::Error::last_os_error());
        }
        let created = CreateProcessW(
            null(),
            command.as_mut_ptr(),
            null(),
            null(),
            0,
            EXTENDED_STARTUPINFO_PRESENT,
            null(),
            null(),
            &raw const startup.StartupInfo,
            &mut made,
        );
        let error = std::io::Error::last_os_error();
        DeleteProcThreadAttributeList(list);
        assert_ne!(created, 0, "{error}");
        drop(OwnedHandle::from_raw_handle(made.hThread));
        OwnedHandle::from_raw_handle(made.hProcess)
    }
}
