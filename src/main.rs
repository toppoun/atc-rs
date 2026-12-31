use std::process::ExitCode;

mod app_context;
mod atcoder;
// S2でphysical attemptのcancel/outcome境界だけを実装する。
// production workerへの接続は後続段階で行う。
#[cfg_attr(not(test), allow(dead_code))]
mod attempt;
mod auth;
mod branding;
mod child_process;
mod cli;
mod commands;
mod comparator;
mod config;
mod debug;
// Only macOS has a debugger so far; its shared parts are compiled and tested everywhere.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod debugger;
mod doctor;
// This slice establishes the boundary for later frontend actions; no production caller exists yet.
#[allow(dead_code)]
mod editor;
mod error;
mod language;
mod model;
mod paths;
mod runner;
mod safe_file;
mod settings;
mod settings_store;
// Naming rules of multiple sources per problem (M1). Parsing is used by Watch and execution
// since M2; generating names (`next_source_name`) and some accessors connect in M4.
#[cfg_attr(not(test), allow(dead_code))]
mod source_name;
mod stress;
mod template;
#[cfg(all(test, windows))]
mod test_console;
#[cfg(test)]
mod test_tools;
mod tui;
mod ui;
mod user_config_fs;
// Phase 1 establishes persistence for a later TUI feature; no production caller exists yet.
#[cfg_attr(not(test), allow(dead_code))]
mod user_input;
mod watcher;
mod workspace;
// Contest history operations connect in a later phase.
#[allow(dead_code)]
mod workspace_registry;
use crate::error::AppError;
use ui::{Event, Reporter, TerminalReporter};

// Only the one-shot CLI test/stress commands translate verdicts to process status. The
// normal reporter still receives each event exactly once; TUI/plain watch keep their
// existing outcome and operational-error semantics.
fn run_verdict_command(
    reporter: &mut dyn Reporter,
    command: impl FnOnce(&mut dyn Reporter) -> Result<(), AppError>,
) -> Result<ExitCode, AppError> {
    struct VerdictReporter<'a> {
        inner: &'a mut dyn Reporter,
        failed: bool,
    }
    impl Reporter for VerdictReporter<'_> {
        fn report(&mut self, event: Event<'_>) {
            self.failed |= matches!(
                event,
                Event::CompileFailed { .. }
                    | Event::SavedStressCaseSkipped { .. }
                    | Event::CompileTimedOut { .. }
                    | Event::TestCaseWrongAnswer { .. }
                    | Event::TestCaseRuntimeError { .. }
                    | Event::TestCaseTimedOut { .. }
                    | Event::StressFailed { .. }
                    | Event::StressCancelled { .. }
            );
            self.inner.report(event);
        }
    }
    let mut verdict = VerdictReporter {
        inner: reporter,
        failed: false,
    };
    command(&mut verdict)?;
    Ok(if verdict.failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    })
}

fn main() -> ExitCode {
    match run() {
        Ok(exit_code) => exit_code,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(debug_assertions)]
fn is_exact_tui_demo_invocation(args: impl IntoIterator<Item = std::ffi::OsString>) -> bool {
    let mut args = args.into_iter();
    let _program = args.next();
    args.next().as_deref() == Some(std::ffi::OsStr::new("--tui-demo")) && args.next().is_none()
}

fn run() -> Result<ExitCode, AppError> {
    #[cfg(debug_assertions)]
    if is_exact_tui_demo_invocation(std::env::args_os()) {
        tui::demo::run()?;
        return Ok(ExitCode::SUCCESS);
    }

    #[cfg(debug_assertions)]
    if std::env::args_os()
        .skip(1)
        .eq(["--tui-folder-picker-probe"])
    {
        tui::folder_selection::probe::run()?;
        return Ok(ExitCode::SUCCESS);
    }

    let cli = cli::Cli::parse();

    let mut reporter = TerminalReporter::default();

    match cli.command {
        None => {
            commands::run_application()?;
        }

        Some(cli::Command::Workspace(cli::WorkspaceCommand::Init)) => {
            commands::init(&mut reporter)?;
        }

        Some(cli::Command::Configuration(cli::ConfigurationCommand::Config {
            command: cli::ConfigCommand::Init,
        })) => {
            commands::config_init(&mut reporter)?;
        }

        Some(cli::Command::Contest(cli::ContestCommand::New { contest, language })) => {
            commands::new(&contest, language, &mut reporter)?;
        }

        Some(cli::Command::Contest(cli::ContestCommand::Refresh {
            contest,
            force,
            all,
            dry_run,
            yes,
        })) => {
            if all {
                return commands::run_batch(
                    commands::BatchOperation::Refresh { force },
                    dry_run,
                    yes,
                );
            }
            commands::refresh(contest, force, &mut reporter)?;
        }

        Some(cli::Command::Contest(cli::ContestCommand::Migrate(args))) => {
            if args.all {
                return commands::run_batch(
                    commands::BatchOperation::Migrate,
                    args.dry_run,
                    args.yes,
                );
            }
            commands::migrate(args, &mut reporter)?;
        }

        Some(cli::Command::Contest(cli::ContestCommand::Contest { contest_id })) => {
            commands::contest(&contest_id, &mut reporter)?;
        }

        Some(cli::Command::RunTest(cli::RunTestCommand::Test {
            problem,
            contest,
            language,
            debug,
        })) => {
            return run_verdict_command(&mut reporter, |reporter| {
                commands::test(&problem, contest.as_deref(), language, debug, reporter)
            });
        }

        Some(cli::Command::RunTest(cli::RunTestCommand::Watch { plain, contest })) => {
            if plain {
                commands::watch(contest.as_deref(), &mut reporter)?;
            } else {
                commands::watch_tui(contest.as_deref())?;
            }
        }

        Some(cli::Command::RunTest(cli::RunTestCommand::Stress(args))) => match args.command {
            Some(cli::StressSubcommand::Init(init)) => {
                commands::stress_init(&init.problem, init.contest.as_deref(), &mut reporter)?;
            }
            None => {
                let problem = args
                    .run
                    .problem
                    .expect("clap requires a problem when no stress subcommand is selected");
                return run_verdict_command(&mut reporter, |reporter| {
                    commands::stress(
                        &problem,
                        args.run.contest.as_deref(),
                        args.run.language,
                        args.run.debug,
                        args.run.count,
                        args.run.forever,
                        args.run.seed,
                        reporter,
                    )
                });
            }
        },

        Some(cli::Command::RunTest(cli::RunTestCommand::Submit {
            problem,
            contest,
            language,
            runtime,
        })) => {
            commands::submit(&problem, contest.as_deref(), language, runtime)?;
        }

        Some(cli::Command::Files(cli::FileCommand::Create { name, language })) => {
            commands::create(&name, language, &mut reporter)?;
        }

        Some(cli::Command::Files(cli::FileCommand::Source(args))) => {
            commands::source(args)?;
        }

        Some(cli::Command::Files(cli::FileCommand::Template {
            command: cli::TemplateCommand::Init { language },
        })) => {
            commands::template_init(language, &mut reporter)?;
        }

        Some(cli::Command::Account(cli::AccountCommand::Login)) => {
            commands::login()?;
        }

        Some(cli::Command::Diagnostics(cli::DiagnosticsCommand::Doctor)) => {
            if !commands::doctor(&mut reporter)? {
                return Ok(ExitCode::FAILURE);
            }
        }

        Some(cli::Command::Debugger { command }) => return commands::debugger(command),
    }

    Ok(ExitCode::SUCCESS)
}

#[cfg(all(test, debug_assertions))]
mod tests {
    use std::ffi::OsString;

    use super::is_exact_tui_demo_invocation;

    fn args(values: &[&str]) -> Vec<OsString> {
        std::iter::once("atc")
            .chain(values.iter().copied())
            .map(OsString::from)
            .collect()
    }

    #[test]
    fn tui_demo_dispatch_requires_the_exact_single_argument() {
        assert!(is_exact_tui_demo_invocation(args(&["--tui-demo"])));
        assert!(!is_exact_tui_demo_invocation(args(&[])));
        assert!(!is_exact_tui_demo_invocation(args(&[
            "--tui-demo",
            "--unexpected"
        ])));
        assert!(!is_exact_tui_demo_invocation(args(&[
            "--tui-demo",
            "--help"
        ])));
        assert!(!is_exact_tui_demo_invocation(args(&["--tui-demo", "foo"])));
    }
}
