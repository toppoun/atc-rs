use super::*;
use crate::debugger::platform::windows::job::Ending;
use crate::debugger::platform::windows::job::tests::{alone, counts, new_job};
use crate::debugger::platform::windows::test_support::{
    Helper, Member, idle_program, quiet, system_program, wait_until,
};
use std::fs::File;
use std::io::{Read as _, Write as _};
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;
use windows_sys::Win32::Foundation::{
    GetHandleInformation, HANDLE_FLAG_INHERIT, LocalFree, SetHandleInformation,
};
use windows_sys::Win32::System::Threading::GetProcessHandleCount;
use windows_sys::Win32::UI::Shell::CommandLineToArgvW;

const LIMIT: Duration = Duration::from_secs(30);
const VARIABLE: &str = "ATC_TEST_変数";

/// Reports what it was given.
#[test]
#[ignore = "launched as a child process by spawn tests"]
fn report_helper() {
    let arguments = std::env::args().skip_while(|argument| argument != "--");
    let mut input = String::new();
    io::stdin().read_to_string(&mut input).unwrap();
    let report = serde_json::json!({
        "arguments": arguments.skip(1).collect::<Vec<_>>(),
        "directory": std::env::current_dir().unwrap(),
        "variable": std::env::var(VARIABLE).unwrap(),
        "path": std::env::var_os("PATH").is_some(),
        "input": input,
    });
    println!("report {report}");
    eprintln!("on the other stream");
}

/// Starts programs alone in its process, where nobody else makes handles.
#[test]
#[ignore = "launched as a child process by spawn tests"]
fn host_helper() {
    println!("ready");
    let nothing = File::open("NUL").unwrap();
    let job = new_job();
    let mut started = Vec::new();
    for line in io::stdin().lines() {
        match line.unwrap().as_str() {
            // Whether a program that runs keeps another pipe open, although that handle is
            // inheritable.
            "inherit" => {
                let (mut reader, writer) = io::pipe().unwrap();
                // SAFETY: plain system call on an open handle.
                let made = unsafe {
                    SetHandleInformation(
                        writer.as_raw_handle(),
                        HANDLE_FLAG_INHERIT,
                        HANDLE_FLAG_INHERIT,
                    )
                };
                assert_ne!(made, 0);
                let suspended = create(&job, &idle_program(), &nothing).unwrap();
                started.push(suspended.process().unwrap());
                suspended.resume().unwrap();
                drop(writer);
                let (sender, receiver) = std::sync::mpsc::channel();
                std::thread::spawn(move || sender.send(reader.read(&mut [0]).unwrap()));
                let end = receiver.recv_timeout(Duration::from_secs(5));
                assert!(!started[0].has_ended().unwrap());
                println!("end {end:?}");
            }
            "fail" => {
                // Not counting what the first use of these functions leaves.
                let mut before = 0;
                for round in 0..300 {
                    create(&job, &Command::new(r"C:\no\such\program.exe"), &nothing).unwrap_err();
                    drop(create(&job, &idle_program(), &nothing).unwrap());
                    if round == 50 {
                        before = handles();
                    }
                }
                println!("handles {before} {}", handles());
            }
            other => panic!("{other}"),
        }
    }
}

fn handles() -> u32 {
    let mut count = 0;
    // SAFETY: the handle of this process and a valid output.
    assert_ne!(
        unsafe { GetProcessHandleCount(GetCurrentProcess(), &mut count) },
        0
    );
    count
}

/// With the program and the arguments of `command`, and nothing in its streams.
fn create(job: &Job, command: &Command, nothing: &File) -> io::Result<Suspended> {
    let arguments = command.get_args().map(Into::into).collect::<Vec<_>>();
    let launch = Launch {
        program: Path::new(command.get_program()),
        arguments: &arguments,
        directory: &std::env::temp_dir(),
        environment: &[],
        stdin: nothing.as_handle(),
        stdout: nothing.as_handle(),
        stderr: nothing.as_handle(),
    };
    Suspended::create(job, &launch)
}

#[test]
fn a_process_is_in_its_job_before_it_runs_and_runs_only_when_it_is_resumed() {
    let job = new_job();
    let temp = tempfile::tempdir().unwrap();
    let mark = temp.path().join("it ran");
    let mut command = Command::new(system_program("cmd.exe"));
    command.args(["/d", "/c", "type nul >%ATC_TEST_MARK%"]);
    command.env("ATC_TEST_MARK", format!("\"{}\"", mark.display()));
    let (suspended, member) = Member::suspended(&job, &command);

    assert!(job.contains(&member.process).unwrap());
    assert_eq!(counts(&job), (1, 1));
    // Known to everyone under the identity that its host records.
    let found = Process::find(member.process.id()).unwrap().unwrap();
    assert!(!found.wait(Duration::from_millis(150)).unwrap());
    assert!(!mark.exists());

    suspended.resume().unwrap();
    assert!(found.wait(LIMIT).unwrap());
    assert_eq!(member.process.exit_code().unwrap(), Some(0));
    assert!(mark.exists());
}

#[test]
fn a_process_that_is_not_resumed_is_ended() {
    let _quiet = quiet();
    let job = new_job();
    let (suspended, member) = Member::suspended(&job, &idle_program());
    drop(suspended);
    assert!(member.process.wait(LIMIT).unwrap());
    // The job can still be used.
    let member = Member::start(&job, &idle_program());
    assert!(!member.process.wait(Duration::from_millis(50)).unwrap());
    assert_eq!(job.end(&alone, LIMIT), Ending::Confirmed);
}

#[test]
fn arguments_variables_directory_and_streams_arrive() {
    let job = new_job();
    let temp = tempfile::tempdir().unwrap();
    let directory = temp.path().join("空白 と 日本語");
    std::fs::create_dir(&directory).unwrap();
    let given = [
        "",
        " ",
        "plain",
        "two words",
        "\ttab",
        "\"",
        "say \"hi\"",
        r"back\slash",
        r"C:\ends with one\",
        r"\\server\share\\",
        r#"\""#,
        r#"a\\"b c\"#,
        "%PATH%",
        "&|<>^!",
        "-x",
        "日本語 🦀",
    ];
    let helper = Helper::command(module_path!(), "report_helper");
    let mut arguments = helper.get_args().map(Into::into).collect::<Vec<_>>();
    arguments.push("--".into());
    arguments.extend(given.map(OsString::from));
    let (stdin, mut input) = io::pipe().unwrap();
    let (mut output, stdout) = io::pipe().unwrap();
    let (mut errors, stderr) = io::pipe().unwrap();
    let suspended = Suspended::create(
        &job,
        &Launch {
            program: Path::new(helper.get_program()),
            arguments: &arguments,
            directory: &directory,
            environment: &[(VARIABLE.into(), "値 = 1".into())],
            stdin: stdin.as_handle(),
            stdout: stdout.as_handle(),
            stderr: stderr.as_handle(),
        },
    )
    .unwrap();
    let process = suspended.process().unwrap();
    suspended.resume().unwrap();
    drop((stdin, stdout, stderr));
    input.write_all("入力\n".as_bytes()).unwrap();
    drop(input);

    let mut text = String::new();
    output.read_to_string(&mut text).unwrap();
    let (_, report) = text.split_once("report ").unwrap();
    let report = report.lines().next().unwrap();
    let report = serde_json::from_str::<serde_json::Value>(report).unwrap();
    assert_eq!(report["arguments"], serde_json::json!(given));
    assert_eq!(report["directory"], serde_json::json!(directory));
    assert_eq!(report["variable"], "値 = 1");
    assert_eq!(report["path"], true);
    assert_eq!(report["input"], "入力\n");
    assert!(!text.contains("other stream"));
    text.clear();
    errors.read_to_string(&mut text).unwrap();
    assert!(text.contains("on the other stream"));
    assert!(process.wait(LIMIT).unwrap());
    assert_eq!(process.exit_code().unwrap(), Some(0));
}

#[test]
fn a_program_gets_only_its_three_handles() {
    let mut host = Helper::start(&mut Helper::command(module_path!(), "host_helper"));
    host.expect("ready");
    host.tell("inherit");
    // The program runs, and the pipe has no writer any more.
    assert_eq!(host.expect("end "), "Ok(0)");

    let job = new_job();
    let suspended = create(&job, &idle_program(), &File::open("NUL").unwrap()).unwrap();
    let process = suspended.process().unwrap();
    let handles = [
        suspended.process.as_handle(),
        suspended.thread.as_handle(),
        process.handle(),
    ];
    for handle in handles {
        let mut flags = u32::MAX;
        // SAFETY: an open handle and a valid output.
        let asked = unsafe { GetHandleInformation(handle.as_raw_handle(), &mut flags) };
        assert_ne!(asked, 0);
        assert_eq!(flags & HANDLE_FLAG_INHERIT, 0);
    }
    // What is handed out cannot end the process.
    // SAFETY: plain system call on an open handle.
    let ended = unsafe { TerminateProcess(process.handle().as_raw_handle(), 1) };
    assert_eq!(ended, 0);
    assert!(!process.has_ended().unwrap());
}

#[test]
fn a_start_that_fails_leaves_nothing() {
    let job = new_job();
    let temp = tempfile::tempdir().unwrap();
    let nothing = File::open("NUL").unwrap();
    let no_program = temp.path().join("text.exe");
    std::fs::write(&no_program, "not a program").unwrap();
    let batch = temp.path().join("batch.cmd");
    std::fs::write(&batch, "exit").unwrap();
    let ping = system_program("ping.exe");
    let there = std::env::temp_dir();
    let variable = |name: &str, value: &str| vec![(OsString::from(name), OsString::from(value))];
    let refused = [
        (
            temp.path().join("missing.exe"),
            vec![],
            there.clone(),
            vec![],
        ),
        (no_program, vec![], there.clone(), vec![]),
        // Neither is searched for, nor handed to the command interpreter.
        (PathBuf::from("ping.exe"), vec![], there.clone(), vec![]),
        (batch, vec![], there.clone(), vec![]),
        (ping.clone(), vec!["a\0b"], there.clone(), vec![]),
        (ping.clone(), vec![], temp.path().join("missing"), vec![]),
        (ping.clone(), vec![], there.clone(), variable("", "x")),
        (ping.clone(), vec![], there.clone(), variable("A=B", "x")),
        (ping.clone(), vec![], there.clone(), variable("A", "x\0B=y")),
    ];
    for (program, arguments, directory, environment) in refused {
        let arguments = arguments.into_iter().map(Into::into).collect::<Vec<_>>();
        let launch = Launch {
            program: &program,
            arguments: &arguments,
            directory: &directory,
            environment: &environment,
            stdin: nothing.as_handle(),
            stdout: nothing.as_handle(),
            stderr: nothing.as_handle(),
        };
        assert!(Suspended::create(&job, &launch).is_err(), "{launch:?}");
    }
    assert_eq!(counts(&job), (0, 0));

    let mut host = Helper::start(&mut Helper::command(module_path!(), "host_helper"));
    host.expect("ready");
    host.tell("fail");
    let counted = host.expect("handles ");
    let (before, after) = counted.split_once(' ').unwrap();
    let difference = after.parse::<i64>().unwrap() - before.parse::<i64>().unwrap();
    // 250 rounds. Threads that the system adds in between have a few of their own.
    assert!(difference < 50, "{counted}");
}

/// The process is there, but nobody gets to know it: the host has no right to ask.
#[test]
fn a_process_whose_membership_is_unknown_is_ended() {
    let job = new_job();
    let only_to_assign = duplicate(
        job.handle(),
        Some(windows_sys::Win32::System::SystemServices::JOB_OBJECT_ASSIGN_PROCESS),
        false,
    );
    let only_to_assign = Job::from_handle(only_to_assign.unwrap());
    let nothing = File::open("NUL").unwrap();
    assert!(create(&only_to_assign, &idle_program(), &nothing).is_err());
    assert_eq!(counts(&job).0, 1);
    assert!(wait_until(LIMIT, || counts(&job).1 == 0));
}

#[test]
fn the_system_reads_the_arguments_that_were_given() {
    const SIGNS: [char; 4] = ['a', ' ', '"', '\\'];

    let split = |line: &[u16]| {
        let mut count = 0;
        // SAFETY: a text that ends with a zero. The result is an allocation with `count` texts,
        // which is freed once.
        unsafe {
            let list = CommandLineToArgvW(line.as_ptr(), &mut count);
            assert!(!list.is_null());
            let texts = std::slice::from_raw_parts(list, count as usize)
                .iter()
                .map(|&text| {
                    let length = (0..).take_while(|&at| *text.add(at) != 0).count();
                    String::from_utf16(std::slice::from_raw_parts(text, length)).unwrap()
                })
                .collect::<Vec<_>>();
            LocalFree(list.cast());
            texts
        }
    };
    // Every text of up to five of these signs, each between two others.
    let mut texts = vec![String::new()];
    let mut longest = texts.clone();
    for _ in 0..5 {
        longest = longest
            .iter()
            .flat_map(|text| SIGNS.map(|sign| format!("{text}{sign}")))
            .collect();
        texts.extend(longest.iter().cloned());
    }
    assert_eq!(texts.len(), 1365);
    let program = r"C:\Program Files\a b\gdb.exe";
    for text in texts {
        let arguments = [text.as_str(), r"x\", text.as_str(), "y"];
        let line = command_line(Path::new(program), &arguments.map(Into::into)).unwrap();
        let [one, two, three, four] = arguments;
        assert_eq!(split(&line), [program, one, two, three, four]);
    }
    assert!(command_line(Path::new("a\"b"), &[]).is_err());
}

#[test]
fn variables_are_replaced_without_regard_to_case_and_in_order() {
    let pairs = |pairs: &[(&str, &str)]| {
        pairs
            .iter()
            .map(|(name, value)| (OsString::from(name), OsString::from(value)))
            .collect::<Vec<_>>()
    };
    let block = |current: &[(&str, &str)], changes: &[(&str, &str)]| {
        let block = environment_block(pairs(current).into_iter(), &pairs(changes)).unwrap();
        String::from_utf16(&block).unwrap()
    };
    assert_eq!(
        block(
            &[("=C:", r"C:\a"), ("Path", "old"), ("b", "2"), ("Ä", "3")],
            &[
                ("PATH", "new"),
                ("a", "1"),
                ("C", "x"),
                ("c", "last"),
                ("ä", "")
            ],
        ),
        "=C:=C:\\a\0a=1\0b=2\0c=last\0PATH=new\0ä=\0\0"
    );
    assert_eq!(block(&[], &[]), "\0\0");
}

/// DBG1_WC3_DESIGN.md 8.4: what is started may be written to a log, but the values of its variables
/// must not, since they can carry anything.
#[test]
fn what_is_started_shows_the_names_of_its_variables_but_not_their_values() {
    let nothing = File::open("NUL").unwrap();
    let environment = [(
        OsString::from("ATC_TEST_SECRET_NAME"),
        OsString::from("secret value"),
    )];
    let launch = Launch {
        program: Path::new(r"C:\program.exe"),
        arguments: &[OsString::from("--argument")],
        directory: Path::new(r"C:\"),
        environment: &environment,
        stdin: nothing.as_handle(),
        stdout: nothing.as_handle(),
        stderr: nothing.as_handle(),
    };
    let shown = format!("{launch:?}");
    assert!(shown.contains("ATC_TEST_SECRET_NAME"), "{shown}");
    assert!(shown.contains("--argument"), "{shown}");
    assert!(!shown.contains("secret value"), "{shown}");
}
