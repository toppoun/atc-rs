//! GDB's own debug adapter, on Windows (DBG1_WINDOWS_SPEC.md 1, 5, 7).
//!
//! A session finds its GDB once, when it starts ([`check`]): in the directory of the configured
//! compiler, or else on `PATH`. It asks that GDB what it can do before anything is made, and records
//! where it is in the session ([`GdbRecord`]), so that every host of the session starts the same
//! one, whatever `PATH` the editor has. A request never names it. The record also tells the checked
//! file from another one at that path ([`FileStamp`]): a host that finds GDB replaced or changed,
//! as an update of MSYS2 during a session does, starts nothing (R-2 of DBG1_WD_REVIEW_R1.md). That
//! is about `gdb.exe` alone, not the libraries and Python files that it loads, and its contents are
//! not compared.
//!
//! The version alone decides nothing about safety. A GDB without a debug adapter (before 14) or
//! without what the launch hook needs is refused. One that has all of it but is not the version that
//! was tried on a real machine ([`VERIFIED`]) is used with a warning that says so; the hook still
//! checks every run, and keeps the program from running when it cannot.
//!
//! The host starts it as `gdb -nh -q -x <hook> -ex <check> -i=dap` ([`arguments`]). `-nh` leaves out
//! only the initialization file of the user: the one of the system registers the printers of
//! libstdc++ in MSYS2, which `-nx` would leave out. GDB goes on after an error in a script that it
//! runs, and would then run the program without the check, so the hook is wrapped ([`launch_hook`]):
//! if it cannot be installed for any reason, also if it cannot be compiled, GDB ends at once with
//! [`HOOK_FAILED`]. GDB also goes on with only a warning when it cannot read the file at all, which
//! no wrapper can catch, so the hook marks its complete installation as its last step, and the
//! command after it ([`INSTALLED`]) ends GDB with the same code without the mark (R-1 of
//! DBG1_WD_REVIEW_R1.md). The host keeps the file open, so that nobody changes it, besides.

use serde::{Deserialize, Serialize};
use std::ffi::OsString;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::debugger::platform::{tool_path, values_pipe};
use crate::debugger::types::{
    AdapterInstanceId, DebuggerError, ExecutionGeneration, Nonce, SessionId,
};
use crate::runner::{self, ExecutionOutcome};

/// The hook itself; [`launch_hook`] wraps it.
const BODY: &str = include_str!("gdb_launch.py");

/// What reads the variables for the screen of atc: the part of GDB, and the part that is the same for
/// every debugger, which it needs. The hook starts them as its last step, from text: joined to the
/// hook, a mistake in them would keep the hook from being installed.
const VALUES: &str = include_str!("gdb_values.py");
const VALUES_CORE: &str = include_str!("values_core.py");

/// What makes F10 fast on a loop that is written on one line. The hook starts it as the variables, from
/// a text of its own, for the same reason.
const STEPS: &str = include_str!("gdb_step.py");

/// The exit code of GDB when its launch hook could not be installed, or could not keep a program
/// that may not run from running past the start of `main` (`gdb_launch.py`).
pub(in crate::debugger) const HOOK_FAILED: i32 = 9;

/// The attribute of the module `gdb` in which the hook leaves the nonce of the request once it is
/// installed completely (`MARK` in `gdb_launch.py`).
const MARK: &str = "atc_launch_hook";

/// What GDB runs after the hook: Python that ends GDB with [`HOOK_FAILED`] unless the hook left its
/// mark with the nonce of this request. A command that fails makes GDB only print an error, so
/// everything that can fail is caught inside; `os` is loaded before Python runs anything.
fn installed() -> String {
    format!(
        "python exec(\"import os\\ntry:\\n    import gdb\\n    installed = \
         getattr(gdb, '{MARK}', None) == os.environ['{NONCE}']\\nexcept BaseException:\\n    \
         installed = False\\nif not installed:\\n    os._exit({HOOK_FAILED})\\n\")"
    )
}

/// The variable with the nonce of the request, which the hook checks and marks.
const NONCE: &str = "ATC_DEBUGGER_NONCE";

/// The version that was tried with atc on a real machine (DBG1_WINDOWS_SPEC.md 12).
pub(in crate::debugger) const VERIFIED: (u32, u32) = (17, 2);

/// The first version with a debug adapter that the hook can work with.
const FIRST: u32 = 14;

/// The name of GDB's program.
const PROGRAM: &str = "gdb.exe";

/// How long GDB may take to answer what it can do.
const PROBE_TIMEOUT: Duration = Duration::from_secs(20);

/// What the owner records in the session about its GDB, for the hosts.
pub(in crate::debugger) const RECORD: &str = "gdb.json";

const INSTALL: &str = "install MSYS2's GDB with `pacman -S mingw-w64-ucrt-x86_64-gdb` (in the \
                       same environment as the compiler) and run the command again";

/// `gdb.json`: the GDB that every host of the session starts, in the form for tools, and the file
/// that the owner checked there.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::debugger) struct GdbRecord {
    pub(in crate::debugger) program: PathBuf,
    pub(in crate::debugger) file: FileStamp,
}

/// What is compared to notice that the file at a path was replaced or changed. Another value says
/// that it was. The same values do not prove the same contents, which are not compared: a file that
/// was written to may keep its size and its last write time (DBG1_WINDOWS_SPEC.md 18.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::debugger) struct FileStamp {
    volume: u32,
    index: u64,
    size: u64,
    written: u64,
}

/// The GDB of a new session, and what the user is to be told about it.
#[derive(Debug)]
pub(in crate::debugger) struct Gdb {
    /// In the form for tools.
    pub(in crate::debugger) program: PathBuf,
    /// The file that was checked.
    pub(in crate::debugger) file: FileStamp,
    pub(in crate::debugger) warnings: Vec<String>,
}

impl Gdb {
    /// What the session records about it for its hosts.
    pub(in crate::debugger) fn record(&self) -> GdbRecord {
        GdbRecord {
            program: self.program.clone(),
            file: self.file,
        }
    }
}

/// Finds GDB for programs that `compiler` builds, and checks what it can do. `is_cancelled` ends the
/// check early (Ctrl+C): the process that answers is ended and waited for all the same.
pub(in crate::debugger) fn check(
    compiler: &str,
    is_cancelled: &dyn Fn() -> bool,
) -> Result<Gdb, DebuggerError> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let found = locate(compiler, &path)?;
    // What is asked is the file that is recorded: nobody changes it until the answer is in.
    let (checked, file) = open_unchanging(&found.program)
        .and_then(|checked| Ok((stamp(&checked)?, checked)))
        .map(|(file, checked)| (checked, file))
        .map_err(|error| {
            DebuggerError::Environment(format!(
                "GDB at {} cannot be opened: {error}",
                found.program.display()
            ))
        })?;
    let probe = probe(&found.program, is_cancelled)?;
    drop(checked);
    let mut warnings = judge(&found.program, &probe).map_err(DebuggerError::Environment)?;
    if let Some(compiler) = found.compiler.filter(|_| !found.beside_compiler) {
        warnings.push(format!(
            "GDB was found on PATH at {}, not next to the compiler {}; the program runs with the \
             C++ runtime of GDB's directory",
            found.program.display(),
            compiler.display()
        ));
    }
    Ok(Gdb {
        program: found.program,
        file,
        warnings,
    })
}

/// Opens the regular file at `program` so that nobody writes, moves, or removes it while the handle
/// is open; others may read and run it. A link is not followed.
fn open_unchanging(program: &Path) -> std::io::Result<std::fs::File> {
    use std::os::windows::fs::{MetadataExt as _, OpenOptionsExt as _};
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
    };

    let file = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(program)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "GDB is not a regular file",
        ));
    }
    Ok(file)
}

fn stamp(file: &std::fs::File) -> std::io::Result<FileStamp> {
    use std::os::windows::io::AsRawHandle as _;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };

    let mut information = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: `file` keeps the handle valid for the call, and the buffer is writable.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut information) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    let joined = |high: u32, low: u32| (u64::from(high) << 32) | u64::from(low);
    let written = information.ftLastWriteTime;
    Ok(FileStamp {
        volume: information.dwVolumeSerialNumber,
        index: joined(information.nFileIndexHigh, information.nFileIndexLow),
        size: joined(information.nFileSizeHigh, information.nFileSizeLow),
        written: joined(written.dwHighDateTime, written.dwLowDateTime),
    })
}

#[derive(Debug, PartialEq, Eq)]
struct Found {
    program: PathBuf,
    /// The compiler, if it was found.
    compiler: Option<PathBuf>,
    beside_compiler: bool,
}

/// GDB next to the compiler, else the first one on `path`, in the form for tools.
fn locate(compiler: &str, path: &std::ffi::OsStr) -> Result<Found, DebuggerError> {
    let compiler = find_program(compiler, path);
    let beside = compiler
        .as_deref()
        .and_then(Path::parent)
        .map(|directory| directory.join(PROGRAM))
        .filter(|program| program.is_file());
    let beside_compiler = beside.is_some();
    let program = beside
        .or_else(|| find_program(PROGRAM, path))
        .ok_or_else(|| {
            DebuggerError::Environment(format!(
                "GDB was found neither next to the C++ compiler nor on PATH; {INSTALL}"
            ))
        })?;
    let unusable = |reason: String| {
        DebuggerError::Environment(format!(
            "GDB at {} cannot be used: {reason}",
            program.display()
        ))
    };
    let program = tool_path::of_existing(&program)
        .map_err(|error| unusable(error.to_string()))?
        .map_err(|unfit| unusable(unfit.to_string()))?;
    Ok(Found {
        program,
        compiler,
        beside_compiler,
    })
}

/// Where `name` is, as `PATH` finds a program: a name with a directory as it is, else the first
/// directory of `path` that has it. `.exe` is added to a name without an extension.
fn find_program(name: &str, path: &std::ffi::OsStr) -> Option<PathBuf> {
    let given = Path::new(name);
    let candidates = |directory: &Path| {
        let mut names = vec![directory.join(given)];
        if given.extension().is_none() {
            names.push(directory.join(given.with_extension("exe")));
        }
        names
    };
    let has_directory = given.is_absolute() || name.contains(['\\', '/']);
    let found = if has_directory {
        candidates(Path::new(""))
            .into_iter()
            .find(|file| file.is_file())
    } else {
        std::env::split_paths(path)
            .filter(|directory| directory.is_absolute())
            .flat_map(|directory| candidates(&directory))
            .find(|file| file.is_file())
    };
    found.and_then(|file| std::fs::canonicalize(file).ok())
}

/// What GDB says that it can do.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
struct Probe {
    version: String,
    /// Its debug adapter, the package `gdb.dap`.
    dap: bool,
    /// `gdb.Inferior.arguments`, through which the adapter sets the arguments as one string.
    arguments: bool,
    /// `gdb.events.new_thread`, at which the hook records the program.
    threads: bool,
    /// The names of the printers that are registered for every program.
    printers: Vec<String>,
}

const PROBE_MARK: &str = "atc-gdb-probe ";

/// One line of Python for GDB's `python` command.
const PROBE: &str = "import gdb, json, importlib.util as u; print('atc-gdb-probe ' + json.dumps({\
     'version': gdb.VERSION, 'dap': u.find_spec('gdb.dap') is not None, \
     'arguments': hasattr(gdb.Inferior, 'arguments'), \
     'threads': hasattr(gdb.events, 'new_thread'), \
     'printers': [str(getattr(p, 'name', '')) for p in gdb.pretty_printers]}))";

/// Asks `program` what it can do, for at most [`PROBE_TIMEOUT`] or until `is_cancelled`. The runner
/// keeps the process and whatever it starts in a tree that it ends and waits for in every case.
fn probe(program: &Path, is_cancelled: &dyn Fn() -> bool) -> Result<Probe, DebuggerError> {
    let directory = program.parent().unwrap_or(Path::new("."));
    let arguments = ["-nh", "-q", "-batch", "-ex", &format!("python {PROBE}")]
        .map(OsString::from)
        .to_vec();
    let failed = |detail: String| {
        DebuggerError::Environment(format!(
            "GDB at {} did not say what it can do: {detail}; {INSTALL}",
            program.display()
        ))
    };
    let result = runner::execute_with_cancel_in(
        program,
        &arguments,
        "",
        PROBE_TIMEOUT,
        is_cancelled,
        directory,
    )
    .map_err(|error| {
        if crate::attempt::io_error_is_clean_cancellation(&error) {
            DebuggerError::Cancelled
        } else {
            failed(error.to_string())
        }
    })?;
    if let Some(line) = result
        .stdout
        .lines()
        .find_map(|line| line.strip_prefix(PROBE_MARK))
    {
        return serde_json::from_str(line).map_err(|error| failed(error.to_string()));
    }
    if result.stderr.contains("Python scripting is not supported") {
        return Err(DebuggerError::Environment(format!(
            "GDB at {} has no Python, which its debug adapter needs; {INSTALL}",
            program.display()
        )));
    }
    let detail = match result.outcome {
        ExecutionOutcome::TimedOut => "it did not answer in time".to_owned(),
        ExecutionOutcome::Exited(_) => {
            let first = result.stderr.lines().find(|line| !line.trim().is_empty());
            first.unwrap_or("it gave no answer").trim().to_owned()
        }
    };
    Err(failed(detail))
}

/// The major and minor version at the start of `text` ("17.2", "16.3.90.20250511-git").
fn version(text: &str) -> Option<(u32, u32)> {
    let mut parts = text.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts
        .next()?
        .chars()
        .take_while(char::is_ascii_digit)
        .collect::<String>()
        .parse()
        .ok()?;
    Some((major, minor))
}

/// Whether GDB can serve as the adapter, and what to tell the user if it can. Only what it has
/// decides; a version that was not tried is used with a warning.
fn judge(program: &Path, probe: &Probe) -> Result<Vec<String>, String> {
    let name = format!("GDB {} at {}", probe.version, program.display());
    let Some(found) = version(&probe.version) else {
        return Err(format!("the version of {name} cannot be read"));
    };
    if found.0 < FIRST || !probe.dap {
        return Err(format!(
            "{name} has no debug adapter; the debugger needs GDB {FIRST} or later \
             (atc was tried with {}.{}); {INSTALL}",
            VERIFIED.0, VERIFIED.1
        ));
    }
    let mut missing = Vec::new();
    if !probe.arguments {
        missing.push("gdb.Inferior.arguments");
    }
    if !probe.threads {
        missing.push("gdb.events.new_thread");
    }
    if !missing.is_empty() {
        return Err(format!(
            "{name} lacks what atc needs to check the program before it runs: {}",
            missing.join(", ")
        ));
    }
    let mut warnings = Vec::new();
    if found != VERIFIED {
        warnings.push(format!(
            "{name} has not been tried with atc, only {}.{} has: it has what atc needs, and atc \
             still checks every run before the program reaches main, but how its debug adapter \
             stops, shows values, and reports exit codes has not been verified",
            VERIFIED.0, VERIFIED.1
        ));
    }
    if !probe
        .printers
        .iter()
        .any(|printer| printer.starts_with("libstdc++"))
    {
        warnings.push(format!(
            "{name} has no printers for the C++ standard library, so containers show their \
             internals (MSYS2's GDB registers them in its own etc\\gdbinit)"
        ));
    }
    Ok(warnings)
}

/// The script that GDB runs with `-x`: the hook in a wrapper that ends GDB when the hook cannot be
/// installed. The hook is in it as hexadecimal text, so that the wrapper is the only Python that GDB
/// compiles itself.
pub(in crate::debugger) fn launch_hook() -> String {
    wrap(BODY)
}

fn wrap(body: &str) -> String {
    wrap_with(body, VALUES_CORE, VALUES, STEPS)
}

/// `body` finds `core`, `values`, and `steps` as the hexadecimal texts VALUES_CORE, VALUES, and STEPS.
fn wrap_with(body: &str, core: &str, values: &str, steps: &str) -> String {
    let hexadecimal = |text: &str| {
        let mut hexadecimal = String::with_capacity(2 * text.len());
        for byte in text.bytes() {
            write!(hexadecimal, "{byte:02x}").expect("a string can be written to");
        }
        hexadecimal
    };
    let [body, core, values, steps] = [body, core, values, steps].map(hexadecimal);
    format!(
        "# The launch hook of GDB for an atc debug session (src/debugger/adapter/gdb.rs).\n\
         # If it cannot be installed, GDB ends here: it would run the program without it.\n\
         import os\n\
         try:\n    \
             exec(compile(bytes.fromhex(\"{body}\").decode(\"utf-8\"), \
             \"atc-launch-hook\", \"exec\"), {{\"__name__\": \"atc_launch_hook\", \
             \"VALUES_CORE\": \"{core}\", \"VALUES\": \"{values}\", \"STEPS\": \"{steps}\"}})\n\
         except BaseException:\n    \
             os._exit({HOOK_FAILED})\n"
    )
}

/// The arguments of GDB, with `hook` in the form for tools. GDB runs `-x` and `-ex` in their order,
/// before it reads the debug protocol.
pub(in crate::debugger) fn arguments(hook: &Path) -> Vec<OsString> {
    let mut arguments = ["-nh", "-q", "-x"].map(OsString::from).to_vec();
    arguments.push(hook.as_os_str().to_owned());
    arguments.push("-ex".into());
    arguments.push(installed().into());
    arguments.push("-i=dap".into());
    arguments
}

/// What the hook needs to know. It removes these variables from the environment of the program.
/// `directory` is the session in the form for tools. The last two are the pipes for the variables,
/// which the owner made for this run, if it could.
pub(in crate::debugger) fn hook_environment(
    session: &SessionId,
    directory: &Path,
    adapter: AdapterInstanceId,
    generation: ExecutionGeneration,
    nonce: &Nonce,
) -> Vec<(OsString, OsString)> {
    let pipes = values_pipe::Names::new(session, generation);
    [
        ("ATC_DEBUGGER_SESSION", OsString::from(session.as_str())),
        ("ATC_DEBUGGER_SESSION_DIR", directory.as_os_str().to_owned()),
        ("ATC_DEBUGGER_ADAPTER", adapter.to_string().into()),
        ("ATC_DEBUGGER_GENERATION", generation.0.to_string().into()),
        (NONCE, nonce.as_str().into()),
        ("ATC_DEBUGGER_VIEW_PIPE", pipes.view.into()),
        ("ATC_DEBUGGER_VALUES_PIPE", pipes.values.into()),
    ]
    .map(|(name, value)| (OsString::from(name), value))
    .to_vec()
}

/// `PATH` with the directory of GDB first, so that the program loads the C++ runtime of that
/// directory, whatever `PATH` the editor gave the host (DBG1_WINDOWS_SPEC.md 7.2).
pub(in crate::debugger) fn path_with(directory: &Path) -> std::io::Result<OsString> {
    let current = std::env::var_os("PATH").unwrap_or_default();
    let directories = std::iter::once(directory.to_path_buf())
        .chain(std::env::split_paths(&current).filter(|other| other.as_path() != directory));
    std::env::join_paths(directories).map_err(std::io::Error::other)
}

/// The recorded program, if it is still a regular file named `gdb.exe` with the recorded
/// [`FileStamp`], at a path whose form for tools is unchanged. The file comes open so that it stays
/// that one until a process of it was made: then the handle can go, and an update may replace the
/// file again.
pub(in crate::debugger) fn recorded_program(
    record: &GdbRecord,
) -> std::io::Result<(PathBuf, std::fs::File)> {
    use std::os::windows::fs::MetadataExt as _;
    use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;

    let invalid = |message: &str| std::io::Error::new(std::io::ErrorKind::InvalidData, message);
    let program = &record.program;
    let named = program
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.eq_ignore_ascii_case(PROGRAM));
    if !program.is_absolute() || !named {
        return Err(invalid("the session records something else than GDB"));
    }
    let metadata = std::fs::symlink_metadata(program)?;
    if !metadata.is_file() || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(invalid("the GDB of the session is not a regular file"));
    }
    let same = match tool_path::of_existing(program)? {
        Ok(same) if same == *program => same,
        _ => return Err(invalid("the GDB of the session is not where it was")),
    };
    let file = open_unchanging(&same)?;
    if stamp(&file)? != record.file {
        return Err(invalid(
            "GDB was replaced or changed after the debug session checked it (an update of \
             MSYS2?); start a new debug session",
        ));
    }
    Ok((same, file))
}

#[cfg(test)]
pub(in crate::debugger) mod tests {
    use super::*;

    /// The wrapper with another body, for tests of a hook that fails.
    pub(in crate::debugger) fn launch_hook_with(body: &str) -> String {
        wrap(body)
    }

    /// The hook of the product with other texts for the variables.
    pub(in crate::debugger) fn launch_hook_with_values(core: &str, values: &str) -> String {
        wrap_with(BODY, core, values, STEPS)
    }

    /// The hook of the product with other texts for the variables of GDB and for F10.
    pub(in crate::debugger) fn launch_hook_with_steps(values: &str, steps: &str) -> String {
        wrap_with(BODY, VALUES_CORE, values, steps)
    }

    /// The body of the product, for tests that change a part of it.
    pub(in crate::debugger) fn launch_hook_body() -> &'static str {
        BODY
    }

    fn probe(version: &str) -> Probe {
        Probe {
            version: version.into(),
            dap: true,
            arguments: true,
            threads: true,
            printers: vec!["builtin".into(), "libstdc++-v6".into()],
        }
    }

    #[test]
    fn versions_are_read_from_their_start() {
        assert_eq!(version("17.2"), Some((17, 2)));
        assert_eq!(version("16.3.90.20250511-git"), Some((16, 3)));
        assert_eq!(version("18.1"), Some((18, 1)));
        for text in ["", "17", "x.2", "17.x"] {
            assert_eq!(version(text), None, "{text:?}");
        }
    }

    #[test]
    fn only_what_gdb_has_decides_and_an_untried_version_is_told() {
        let program = Path::new(r"C:\msys64\ucrt64\bin\gdb.exe");
        assert_eq!(judge(program, &probe("17.2")), Ok(Vec::new()));
        let warnings = judge(program, &probe("18.1")).unwrap();
        assert_eq!(warnings.len(), 1);
        assert!(
            warnings[0].contains("GDB 18.1") && warnings[0].contains("only 17.2"),
            "{warnings:?}"
        );
        // Without a debug adapter, whatever the version says.
        for refused in ["13.2", "12.1"] {
            let message = judge(program, &probe(refused)).unwrap_err();
            assert!(message.contains("no debug adapter"), "{message}");
        }
        let message = judge(
            program,
            &Probe {
                dap: false,
                ..probe("17.2")
            },
        )
        .unwrap_err();
        assert!(message.contains("no debug adapter"), "{message}");
        let message = judge(
            program,
            &Probe {
                arguments: false,
                threads: false,
                ..probe("17.2")
            },
        )
        .unwrap_err();
        assert!(
            message.contains("gdb.Inferior.arguments") && message.contains("new_thread"),
            "{message}"
        );
        assert!(judge(program, &probe("unknown")).is_err());
        let warnings = judge(
            program,
            &Probe {
                printers: vec!["builtin".into()],
                ..probe("17.2")
            },
        )
        .unwrap();
        assert!(warnings[0].contains("printers"), "{warnings:?}");
    }

    #[test]
    fn gdb_is_taken_next_to_the_compiler_before_path() {
        let temp = tempfile::tempdir().unwrap();
        let compilers = temp.path().join("compilers");
        let tools = temp.path().join("tools");
        for directory in [&compilers, &tools] {
            std::fs::create_dir(directory).unwrap();
            std::fs::write(directory.join(PROGRAM), b"").unwrap();
        }
        std::fs::write(compilers.join("g++.exe"), b"").unwrap();
        let path = std::env::join_paths([&tools, &compilers]).unwrap();
        let tool = |path: &Path| tool_path::of_existing(path).unwrap().unwrap();

        let found = locate("g++", &path).unwrap();
        assert_eq!(found.program, tool(&compilers.join(PROGRAM)));
        assert!(found.beside_compiler);
        let named = compilers.join("g++.exe");
        let found = locate(named.to_str().unwrap(), &path).unwrap();
        assert_eq!(found.program, tool(&compilers.join(PROGRAM)));

        // Without one next to the compiler, the first on PATH.
        std::fs::remove_file(compilers.join(PROGRAM)).unwrap();
        let found = locate("g++", &path).unwrap();
        assert_eq!(found.program, tool(&tools.join(PROGRAM)));
        assert!(!found.beside_compiler);
        assert_eq!(found.compiler, Some(std::fs::canonicalize(&named).unwrap()));
        let found = locate("no-such-compiler", &path).unwrap();
        assert_eq!(found.program, tool(&tools.join(PROGRAM)));
        assert_eq!(found.compiler, None);

        let error = locate("g++", &std::env::join_paths([&compilers]).unwrap()).unwrap_err();
        assert!(error.to_string().contains("pacman"), "{error}");
    }

    #[test]
    fn a_gdb_whose_path_tools_cannot_use_is_refused() {
        let temp = tempfile::tempdir().unwrap();
        let directory = temp.path().join("ツール");
        std::fs::create_dir(&directory).unwrap();
        std::fs::write(directory.join(PROGRAM), b"").unwrap();
        let path = std::env::join_paths([&directory]).unwrap();
        let error = locate("g++", &path).unwrap_err();
        assert!(error.to_string().contains("ASCII"), "{error}");
    }

    #[test]
    fn gdb_is_started_with_the_initialization_of_the_system_and_the_hook() {
        let arguments = arguments(Path::new(r"C:\s\adapters\1.hook.py"));
        assert_eq!(
            arguments,
            [
                "-nh",
                "-q",
                "-x",
                r"C:\s\adapters\1.hook.py",
                "-ex",
                &installed(),
                "-i=dap"
            ]
            .map(OsString::from)
        );
        let session = SessionId::random().unwrap();
        let nonce = Nonce::random().unwrap();
        let names = hook_environment(
            &session,
            Path::new(r"C:\s"),
            AdapterInstanceId(2),
            ExecutionGeneration(3),
            &nonce,
        )
        .into_iter()
        .map(|(name, _)| name)
        .collect::<Vec<_>>();
        // The hook removes every one of them from the program's environment by this prefix.
        assert!(
            names
                .iter()
                .all(|name| name.to_str().unwrap().starts_with("ATC_DEBUGGER_"))
        );
        let directory = Path::new(r"C:\msys64\ucrt64\bin");
        let path = path_with(directory).unwrap();
        assert_eq!(std::env::split_paths(&path).next().unwrap(), directory);
    }

    #[test]
    fn the_hook_is_wrapped_so_that_a_failure_ends_gdb() {
        let hook = launch_hook();
        assert!(
            hook.contains("except BaseException:\n    os._exit(9)\n"),
            "{hook}"
        );
        assert!(
            !hook.contains("ATC_DEBUGGER_"),
            "the body is only in the hexadecimal text"
        );
        let hexadecimal = hook.split('"').nth(1).unwrap();
        let bytes = (0..hexadecimal.len())
            .step_by(2)
            .map(|at| u8::from_str_radix(&hexadecimal[at..at + 2], 16).unwrap())
            .collect::<Vec<_>>();
        assert_eq!(String::from_utf8(bytes).unwrap(), BODY);
    }

    /// The two parts that read the variables, and the one for F10, come as texts of their own, which the
    /// hook compiles in a `try` of its own: joined to the hook, a mistake in them would keep the hook
    /// from being installed. What both sides count with is the same.
    #[test]
    fn the_texts_for_the_variables_and_for_f10_are_apart_from_the_hook() {
        let text = |hook: &str, name: &str| {
            let hexadecimal = hook.split(&format!("\"{name}\": \"")).nth(1).unwrap();
            let hexadecimal = hexadecimal.split('"').next().unwrap();
            let bytes = (0..hexadecimal.len())
                .step_by(2)
                .map(|at| u8::from_str_radix(&hexadecimal[at..at + 2], 16).unwrap())
                .collect::<Vec<_>>();
            String::from_utf8(bytes).unwrap()
        };
        assert_eq!(text(&launch_hook(), "VALUES"), VALUES);
        assert_eq!(text(&launch_hook(), "VALUES_CORE"), VALUES_CORE);
        let other = launch_hook_with_values("other い", "other あ");
        assert_eq!(text(&other, "VALUES"), "other あ");
        assert_eq!(text(&other, "VALUES_CORE"), "other い");
        assert_eq!(text(&other, "STEPS"), STEPS);
        let other = launch_hook_with_steps("other あ", "other う");
        assert_eq!(text(&other, "STEPS"), "other う");
        assert_eq!(text(&other, "VALUES"), "other あ");
        assert_eq!(text(&other, "VALUES_CORE"), VALUES_CORE);
        for (name, embedded) in [
            ("gdb_values.py", VALUES),
            ("values_core.py", VALUES_CORE),
            ("gdb_step.py", STEPS),
        ] {
            assert!(
                !embedded.contains('\r'),
                "{name} was checked out with CR LF; see .gitattributes"
            );
        }
        assert_eq!(crate::debugger::values::MAX_LINE, 1024 * 1024);
        assert!(VALUES_CORE.contains("\nMAX_LINE = 1024 * 1024\n"));
        assert!(BODY.contains("bytes.fromhex(VALUES)"));
        assert!(BODY.contains("bytes.fromhex(VALUES_CORE)"));
        assert!(BODY.contains("bytes.fromhex(STEPS)"));
    }

    /// The command after the hook ends GDB unless the hook left the mark of this request, which it
    /// does as the last step of its installation (R-1 of DBG1_WD_REVIEW_R1.md). GDB runs it on a
    /// real machine in `owner_windows_gdb_tests.rs`.
    #[test]
    fn gdb_ends_after_the_hook_unless_the_hook_marked_its_installation() {
        let command = installed();
        assert!(command.starts_with("python exec(\""), "{command}");
        for part in [
            "getattr(gdb, 'atc_launch_hook', None) == os.environ['ATC_DEBUGGER_NONCE']",
            "except BaseException:",
            "os._exit(9)",
        ] {
            assert!(command.contains(part), "{part}: {command}");
        }
        // The hook names the same mark and code, and sets the mark after everything else. Its lines
        // end with LF on every checkout (`.gitattributes`), so atc embeds the same bytes everywhere.
        assert!(
            !BODY.contains('\r'),
            "gdb_launch.py was checked out with CR LF; see .gitattributes"
        );
        assert!(BODY.contains(&format!("\nMARK = \"{MARK}\"\n")));
        assert!(BODY.contains(&format!("\nHOOK_FAILED = {HOOK_FAILED}\n")));
        let install = &BODY[BODY.find("\ndef install():").unwrap()..];
        let marked = install.find("setattr(gdb, MARK, session.nonce)").unwrap();
        for step in [
            "unset environment",
            "wrap_all()",
            "Gate(launch)",
            "new_thread.connect",
            "start_values(launch)",
            "start_steps()",
        ] {
            assert!(install.find(step).unwrap() < marked, "{step}");
        }
        assert_eq!(
            install[marked..].lines().nth(1).map(str::trim),
            Some("return launch")
        );
    }

    /// Ctrl+C ends the question to GDB at once rather than after its limit, and the process that
    /// was asked is gone when the check returns (R-3 of DBG1_WD_REVIEW_R1.md).
    #[test]
    fn a_check_of_gdb_ends_when_it_is_cancelled_and_leaves_no_process() {
        let compiler = std::process::Command::new("g++").arg("--version").output();
        if !compiler.is_ok_and(|output| output.status.success()) {
            eprintln!("skipped: no C++ compiler");
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        // A GDB that never answers. It runs in its own directory and says that it started there.
        std::fs::write(
            temp.path().join("hang.cpp"),
            "#include <windows.h>\n#include <cstdio>\n\
             int main() { FILE *f = fopen(\"started\", \"w\"); if (f) fclose(f); Sleep(INFINITE); }\n",
        )
        .unwrap();
        let built = std::process::Command::new("g++")
            .args(["-static", "hang.cpp", "-o", PROGRAM])
            .current_dir(temp.path())
            .output()
            .unwrap();
        assert!(built.status.success(), "{built:?}");
        let program = temp.path().join(PROGRAM);
        let started = temp.path().join("started");

        let begun = std::time::Instant::now();
        let error = super::probe(&program, &|| started.exists()).unwrap_err();
        assert!(matches!(error, DebuggerError::Cancelled), "{error:?}");
        assert!(begun.elapsed() < PROBE_TIMEOUT / 2, "{:?}", begun.elapsed());
        // Windows keeps the file of a program that runs. Others (a virus scanner) may hold it for
        // a moment.
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while let Err(error) = std::fs::remove_file(&program) {
            assert!(
                std::time::Instant::now() < deadline,
                "still in use: {error}"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
        // Cancelled before it starts: nothing is started.
        let error = super::probe(&program, &|| true).unwrap_err();
        assert!(matches!(error, DebuggerError::Cancelled), "{error:?}");
    }

    #[test]
    fn only_a_regular_gdb_whose_path_is_unchanged_is_started() {
        let temp = tempfile::tempdir().unwrap();
        let program = temp.path().join(PROGRAM);
        std::fs::write(&program, b"").unwrap();
        let tool = tool_path::of_existing(&program).unwrap().unwrap();
        let file = stamp(&open_unchanging(&tool).unwrap()).unwrap();
        let record = |program: &Path| GdbRecord {
            program: program.to_path_buf(),
            file,
        };
        assert_eq!(recorded_program(&record(&tool)).unwrap().0, tool);
        let other = temp.path().join("other.exe");
        std::fs::write(&other, b"").unwrap();
        for refused in [
            other.clone(),
            PathBuf::from(PROGRAM),
            std::fs::canonicalize(&program).unwrap(),
            temp.path().join("missing").join(PROGRAM),
        ] {
            assert!(recorded_program(&record(&refused)).is_err(), "{refused:?}");
        }
        std::fs::remove_file(&program).unwrap();
        std::fs::create_dir(&program).unwrap();
        assert!(recorded_program(&record(&tool)).is_err());
    }

    /// When the file of [`Checked`] was last written to, in seconds since the Unix epoch.
    const WRITTEN: u64 = 1_700_000_000;

    /// GDB as the owner checked it, in a directory of its own, and the record of it. It was last
    /// written to long before, as an installed one is. The tests set every time that they need to be
    /// the same or another one: Windows gives a write the time of a clock that moves in steps of some
    /// milliseconds, so two writes in a test may have the same one.
    struct Checked {
        directory: tempfile::TempDir,
        record: GdbRecord,
    }

    impl Checked {
        fn new() -> Self {
            let directory = tempfile::tempdir().unwrap();
            let program = directory.path().join(PROGRAM);
            std::fs::write(&program, b"checked").unwrap();
            set_written(&program, WRITTEN);
            let program = tool_path::of_existing(&program).unwrap().unwrap();
            let file = stamp(&open_unchanging(&program).unwrap()).unwrap();
            let record = GdbRecord { program, file };
            assert!(recorded_program(&record).is_ok());
            Self { directory, record }
        }

        /// The file that is there now.
        fn file(&self) -> FileStamp {
            stamp(&open_unchanging(&self.record.program).unwrap()).unwrap()
        }

        #[track_caller]
        fn assert_not_started(&self) {
            let error = recorded_program(&self.record).unwrap_err();
            assert!(
                error.to_string().contains("start a new debug session"),
                "{error}"
            );
        }
    }

    fn set_written(file: &Path, seconds: u64) {
        let time = std::time::UNIX_EPOCH + Duration::from_secs(seconds);
        std::fs::File::options()
            .write(true)
            .open(file)
            .unwrap()
            .set_modified(time)
            .unwrap();
        assert_eq!(std::fs::metadata(file).unwrap().modified().unwrap(), time);
    }

    /// GDB that was written to after the owner checked it is not started by a later host (R-2 of
    /// DBG1_WD_REVIEW_R1.md), also if its size is the same: the write itself gives it another time than the old one.
    #[test]
    fn a_gdb_that_changed_after_the_check_is_not_started() {
        let gdb = Checked::new();
        let checked = gdb.record.file;
        std::fs::write(&gdb.record.program, b"written").unwrap();
        let written = gdb.file();
        assert_ne!(written.written, checked.written);
        assert_eq!(
            FileStamp {
                written: checked.written,
                ..written
            },
            checked
        );
        gdb.assert_not_started();
    }

    #[test]
    fn a_gdb_whose_size_alone_changed_is_not_started() {
        let gdb = Checked::new();
        std::fs::write(&gdb.record.program, b"checked more").unwrap();
        set_written(&gdb.record.program, WRITTEN);
        assert_eq!(
            gdb.file(),
            FileStamp {
                size: 12,
                ..gdb.record.file
            }
        );
        gdb.assert_not_started();
    }

    #[test]
    fn a_gdb_whose_time_alone_changed_is_not_started() {
        let gdb = Checked::new();
        set_written(&gdb.record.program, WRITTEN + 1);
        assert_eq!(
            gdb.file(),
            FileStamp {
                // In units of 100 ns.
                written: gdb.record.file.written + 10_000_000,
                ..gdb.record.file
            }
        );
        gdb.assert_not_started();
    }

    /// GDB that was replaced, as an update of MSYS2 during a session does, is not started, even if
    /// the other file has the same contents and time.
    #[test]
    fn another_gdb_with_the_same_contents_and_time_is_not_started() {
        let gdb = Checked::new();
        let checked = gdb.record.file;
        let replacement = gdb.directory.path().join("new.exe");
        std::fs::write(&replacement, b"checked").unwrap();
        set_written(&replacement, WRITTEN);
        std::fs::rename(&replacement, &gdb.record.program).unwrap();
        let other = gdb.file();
        assert_ne!(other.index, checked.index);
        assert_eq!(
            FileStamp {
                index: checked.index,
                ..other
            },
            checked
        );
        gdb.assert_not_started();

        // A file with the same number on another volume is another one too. Only the record can say
        // so here.
        let mut gdb = Checked::new();
        gdb.record.file.volume ^= 1;
        gdb.assert_not_started();
    }

    /// The file that was compared stays as it is until the host lets it go, after the process was
    /// made: nobody replaces, removes, or writes to it, and others may read it.
    #[test]
    fn the_gdb_that_was_compared_is_not_changed_until_it_is_let_go() {
        let gdb = Checked::new();
        let (program, held) = recorded_program(&gdb.record).unwrap();
        let replacement = gdb.directory.path().join("new.exe");
        std::fs::write(&replacement, b"updated").unwrap();
        let write = || std::fs::OpenOptions::new().write(true).open(&program);
        assert!(std::fs::rename(&replacement, &program).is_err());
        assert!(std::fs::remove_file(&program).is_err());
        assert!(write().is_err());
        assert_eq!(std::fs::read(&program).unwrap(), b"checked");
        assert_eq!(gdb.file(), gdb.record.file);

        // It was the handle that refused them.
        drop(held);
        drop(write().unwrap());
        std::fs::rename(&replacement, &program).unwrap();
        assert_eq!(std::fs::read(&program).unwrap(), b"updated");
        std::fs::remove_file(&program).unwrap();
    }
}
