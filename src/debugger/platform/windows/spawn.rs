//! Starts a program in a job, in separate steps, so that its host can record the process before it
//! does anything:
//!
//! 1. [`Suspended::create`] makes a process that is in the job and has not run an instruction.
//! 2. [`Suspended::process`] identifies it.
//! 3. [`Suspended::resume`] lets it run. Without this step it is ended.
//!
//! The process is a member from the moment in which it exists, because the system itself puts it
//! into the job while it makes it. If the process were put there afterwards, as the runner does, a
//! host that is ended in between would leave a suspended process that nobody finds. The standard
//! library cannot ask for this, so `CreateProcessW` is called here.

use std::cmp::Ordering;
use std::ffi::{OsStr, OsString, c_void};
use std::io;
use std::marker::PhantomData;
use std::os::windows::ffi::OsStrExt as _;
use std::os::windows::io::{
    AsHandle as _, AsRawHandle as _, BorrowedHandle, FromRawHandle as _, OwnedHandle,
};
use std::path::Path;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{DUPLICATE_SAME_ACCESS, DuplicateHandle, HANDLE};
use windows_sys::Win32::Globalization::{CSTR_GREATER_THAN, CSTR_LESS_THAN, CompareStringOrdinal};
use windows_sys::Win32::System::Threading::{
    CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, CreateProcessW, DeleteProcThreadAttributeList,
    EXTENDED_STARTUPINFO_PRESENT, GetCurrentProcess, InitializeProcThreadAttributeList,
    LPPROC_THREAD_ATTRIBUTE_LIST, PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
    PROC_THREAD_ATTRIBUTE_JOB_LIST, PROCESS_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_SYNCHRONIZE, ResumeThread, STARTF_USESTDHANDLES, STARTUPINFOEXW, TerminateProcess,
    UpdateProcThreadAttribute,
};

use super::job::Job;
use super::process::Process;

/// What to start. It shares the console of this process, if there is one. Its `Debug` shows the
/// names of the variables, but not their values.
pub(in crate::debugger) struct Launch<'a> {
    /// An absolute path to an `.exe` file. It is never searched for.
    pub(in crate::debugger) program: &'a Path,
    /// Without the program itself.
    pub(in crate::debugger) arguments: &'a [OsString],
    pub(in crate::debugger) directory: &'a Path,
    /// Added to the variables of this process, or in place of those with the same name.
    pub(in crate::debugger) environment: &'a [(OsString, OsString)],
    /// The only handles that the program gets.
    pub(in crate::debugger) stdin: BorrowedHandle<'a>,
    pub(in crate::debugger) stdout: BorrowedHandle<'a>,
    pub(in crate::debugger) stderr: BorrowedHandle<'a>,
}

impl std::fmt::Debug for Launch<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Launch")
            .field("program", &self.program)
            .field("arguments", &self.arguments)
            .field("directory", &self.directory)
            .field(
                "environment",
                &self
                    .environment
                    .iter()
                    .map(|(name, _)| name)
                    .collect::<Vec<_>>(),
            )
            .field("stdin", &self.stdin)
            .field("stdout", &self.stdout)
            .field("stderr", &self.stderr)
            .finish()
    }
}

/// A process that has not run yet. It is ended when this value is dropped.
#[derive(Debug)]
#[must_use]
pub(in crate::debugger) struct Suspended {
    process: OwnedHandle,
    thread: OwnedHandle,
    may_run: bool,
}

impl Suspended {
    /// Makes the process in `job`. After an error there is none.
    ///
    /// The process gets inheritable copies of the three standard handles, which exist during the
    /// call. A program that another thread starts at that moment, for example with
    /// `std::process::Command`, can inherit them too and keep a stream open. So the host of an
    /// adapter does not start programs on several threads. In tests, the end of a stream can come
    /// late because of it.
    pub(in crate::debugger) fn create(job: &Job, launch: &Launch<'_>) -> io::Result<Self> {
        let program = wide(launch.program.as_os_str())?;
        let is_program = launch
            .program
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("exe"));
        if !launch.program.is_absolute() || !is_program {
            // The system would look for a relative path, and start the command interpreter for a
            // batch file, which reads its arguments differently.
            return Err(invalid("not an absolute path to an .exe file"));
        }
        let mut command_line = command_line(launch.program, launch.arguments)?;
        let directory = wide(launch.directory.as_os_str())?;
        let environment = environment_block(std::env::vars_os(), launch.environment)?;

        let stdin = duplicate(launch.stdin, None, true)?;
        let stdout = duplicate(launch.stdout, None, true)?;
        let stderr = duplicate(launch.stderr, None, true)?;
        let inherited = [&stdin, &stdout, &stderr].map(|stream| stream.as_raw_handle());
        let jobs = [job.handle().as_raw_handle()];
        let mut attributes = Attributes::new(2)?;
        attributes.set(PROC_THREAD_ATTRIBUTE_HANDLE_LIST, &inherited)?;
        attributes.set(PROC_THREAD_ATTRIBUTE_JOB_LIST, &jobs)?;

        let mut startup = STARTUPINFOEXW::default();
        startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
        startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        [
            startup.StartupInfo.hStdInput,
            startup.StartupInfo.hStdOutput,
            startup.StartupInfo.hStdError,
        ] = inherited;
        startup.lpAttributeList = attributes.as_ptr();
        let mut made = PROCESS_INFORMATION::default();
        // SAFETY: every pointer refers to a valid value that lives during the call. The strings end
        // with a zero, the environment with two, and the command line may be changed.
        let created = unsafe {
            CreateProcessW(
                program.as_ptr(),
                command_line.as_mut_ptr(),
                null(),
                null(),
                1,
                CREATE_SUSPENDED | CREATE_UNICODE_ENVIRONMENT | EXTENDED_STARTUPINFO_PRESENT,
                environment.as_ptr().cast(),
                directory.as_ptr(),
                &raw const startup.StartupInfo,
                &mut made,
            )
        };
        if created == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: a successful call returns two owned handles, which are not inheritable.
        let suspended = unsafe {
            Self {
                process: OwnedHandle::from_raw_handle(made.hProcess),
                thread: OwnedHandle::from_raw_handle(made.hThread),
                may_run: false,
            }
        };
        if !job.contains(&suspended.process()?)? {
            return Err(io::Error::other("the process is not in its job"));
        }
        Ok(suspended)
    }

    /// Holds the process beyond this value, without the right to end it.
    pub(in crate::debugger) fn process(&self) -> io::Result<Process> {
        let access = PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE;
        Process::from_handle(duplicate(self.process.as_handle(), Some(access), false)?)
    }

    /// Lets the process run. After an error it is ended.
    pub(in crate::debugger) fn resume(mut self) -> io::Result<()> {
        // SAFETY: plain system call on an open handle.
        if unsafe { ResumeThread(self.thread.as_raw_handle()) } == u32::MAX {
            return Err(io::Error::last_os_error());
        }
        self.may_run = true;
        Ok(())
    }
}

impl Drop for Suspended {
    fn drop(&mut self) {
        if !self.may_run {
            // SAFETY: plain system call on an open handle to the process that this value made. If it
            // fails, the process stays suspended, and ends with its job.
            unsafe { TerminateProcess(self.process.as_raw_handle(), 1) };
        }
    }
}

/// Another handle to the same object, with the same rights unless `access` names them.
fn duplicate(
    handle: BorrowedHandle<'_>,
    access: Option<u32>,
    is_inheritable: bool,
) -> io::Result<OwnedHandle> {
    let mut copy = null_mut();
    let options = if access.is_some() {
        0
    } else {
        DUPLICATE_SAME_ACCESS
    };
    // SAFETY: an open handle, the handle of this process, and a valid output.
    let made = unsafe {
        DuplicateHandle(
            GetCurrentProcess(),
            handle.as_raw_handle(),
            GetCurrentProcess(),
            &mut copy,
            access.unwrap_or(0),
            is_inheritable.into(),
            options,
        )
    };
    if made == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: a successful call returns an owned handle.
    Ok(unsafe { OwnedHandle::from_raw_handle(copy) })
}

/// The list of attributes for a new process. It refers to its values instead of copying them.
struct Attributes<'a> {
    list: Vec<u64>,
    values: PhantomData<&'a [HANDLE]>,
}

impl<'a> Attributes<'a> {
    fn new(count: u32) -> io::Result<Self> {
        let mut size = 0;
        // SAFETY: without a list, this only reports the size of one.
        unsafe { InitializeProcThreadAttributeList(null_mut(), count, 0, &mut size) };
        let mut list = vec![0_u64; size.div_ceil(size_of::<u64>())];
        // SAFETY: the aligned buffer has the size that the system asked for.
        let made = unsafe {
            InitializeProcThreadAttributeList(list.as_mut_ptr().cast(), count, 0, &mut size)
        };
        if made == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            list,
            values: PhantomData,
        })
    }

    fn set(&mut self, attribute: u32, handles: &'a [HANDLE]) -> io::Result<()> {
        // SAFETY: an initialized list, and handles that live as long as it.
        let set = unsafe {
            UpdateProcThreadAttribute(
                self.as_ptr(),
                0,
                attribute as usize,
                handles.as_ptr().cast::<c_void>(),
                size_of_val(handles),
                null_mut(),
                null(),
            )
        };
        if set == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    fn as_ptr(&mut self) -> LPPROC_THREAD_ATTRIBUTE_LIST {
        self.list.as_mut_ptr().cast()
    }
}

impl Drop for Attributes<'_> {
    fn drop(&mut self) {
        // SAFETY: the list was initialized, and nothing uses it any more.
        unsafe { DeleteProcThreadAttributeList(self.as_ptr()) };
    }
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

/// The text without the zero that ends it. One inside would cut it off.
fn units(text: &OsStr) -> io::Result<Vec<u16>> {
    let units = text.encode_wide().collect::<Vec<_>>();
    if units.contains(&0) {
        return Err(invalid("a program, argument, or variable contains a NUL"));
    }
    Ok(units)
}

fn wide(text: &OsStr) -> io::Result<Vec<u16>> {
    let mut units = units(text)?;
    units.push(0);
    Ok(units)
}

/// One text from which the program gets the same arguments back, if it reads them like the C
/// runtime and `CommandLineToArgvW`. Like the standard library, this puts only those in quotes that
/// need them: `cmd.exe` knows its options only without. How `cmd.exe` reads the rest is its own
/// business, which this does not cover.
fn command_line(program: &Path, arguments: &[OsString]) -> io::Result<Vec<u16>> {
    const QUOTE: u16 = b'"' as u16;
    const BACKSLASH: u16 = b'\\' as u16;

    // The first one ends at the next quote, whatever is before it. No path contains a quote.
    let program = units(program.as_os_str())?;
    if program.contains(&QUOTE) {
        return Err(invalid("the path of a program contains a quote"));
    }
    let mut line = vec![QUOTE];
    line.extend(program);
    line.push(QUOTE);
    for argument in arguments {
        let argument = units(argument)?;
        let is_quoted = argument.is_empty()
            || argument.contains(&b' '.into())
            || argument.contains(&b'\t'.into());
        line.push(b' '.into());
        line.extend(is_quoted.then_some(QUOTE));
        // Backslashes stand for themselves, except for those right before a quote.
        let mut backslashes = 0;
        for unit in argument {
            if unit == QUOTE {
                line.extend(std::iter::repeat_n(BACKSLASH, backslashes + 1));
            }
            backslashes = if unit == BACKSLASH {
                backslashes + 1
            } else {
                0
            };
            line.push(unit);
        }
        if is_quoted {
            line.extend(std::iter::repeat_n(BACKSLASH, backslashes));
            line.push(QUOTE);
        }
    }
    line.push(0);
    Ok(line)
}

/// The variables in `changes` and those of `current` with other names, as `CreateProcessW` takes
/// them: in order, and without regard to the case of their names.
fn environment_block(
    current: impl Iterator<Item = (OsString, OsString)>,
    changes: &[(OsString, OsString)],
) -> io::Result<Vec<u16>> {
    let mut variables = Vec::<(Vec<u16>, Vec<u16>)>::new();
    for (name, value) in changes {
        let name = units(name)?;
        if name.is_empty() || name.contains(&b'='.into()) {
            return Err(invalid("not the name of a variable"));
        }
        // The last one counts, as for the standard library.
        variables.retain(|(other, _)| compare_names(other, &name).is_ne());
        variables.push((name, units(value)?));
    }
    let changed = variables.len();
    for (name, value) in current {
        // Some of these names begin with `=`: the directory of each drive.
        let name = units(&name)?;
        if !variables[..changed]
            .iter()
            .any(|(other, _)| compare_names(other, &name).is_eq())
        {
            variables.push((name, units(&value)?));
        }
    }
    variables.sort_by(|(one, _), (other, _)| compare_names(one, other));
    let mut block = Vec::new();
    for (name, value) in variables {
        block.extend(name);
        block.push(b'='.into());
        block.extend(value);
        block.push(0);
    }
    if block.is_empty() {
        block.push(0);
    }
    block.push(0);
    Ok(block)
}

/// As the system compares the names of variables.
fn compare_names(one: &[u16], other: &[u16]) -> Ordering {
    let length = |name: &[u16]| i32::try_from(name.len()).unwrap_or(i32::MAX);
    // SAFETY: two texts of the stated lengths.
    let result = unsafe {
        CompareStringOrdinal(one.as_ptr(), length(one), other.as_ptr(), length(other), 1)
    };
    match result {
        CSTR_LESS_THAN => Ordering::Less,
        CSTR_GREATER_THAN => Ordering::Greater,
        _ => Ordering::Equal,
    }
}

#[cfg(test)]
mod tests;
