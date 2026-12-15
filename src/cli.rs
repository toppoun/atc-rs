use crate::branding::ASCII_LOGO;
use crate::language::{Language, PythonRuntime};
use clap::{Args, Command as ClapCommand, CommandFactory, FromArgMatches, Parser, Subcommand};
use std::io::IsTerminal;
use std::num::{NonZeroU64, NonZeroUsize};
use std::path::PathBuf;

const GRAY: &str = "\x1b[90m";
const RESET: &str = "\x1b[0m";

/// Fast AtCoder workflow from your terminal.
#[derive(Parser, Debug)]
#[command(name = "atc", version, about, long_about = None)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Option<Command>,
}

impl Cli {
    fn command() -> ClapCommand {
        let command = <Self as CommandFactory>::command();
        let mut command_tree = command.clone();
        command_tree.build();

        let color = std::io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none();
        command.override_help(render_help(&command_tree, color))
    }

    pub fn parse() -> Self {
        let mut matches = Self::command().get_matches();

        Self::from_arg_matches_mut(&mut matches).unwrap_or_else(|err| err.exit())
    }
}

#[derive(Subcommand, Debug)]
pub enum Command {
    #[command(flatten)]
    Workspace(WorkspaceCommand),

    #[command(flatten)]
    Configuration(ConfigurationCommand),

    #[command(flatten)]
    Contest(ContestCommand),

    #[command(flatten)]
    RunTest(RunTestCommand),

    #[command(flatten)]
    Files(FileCommand),

    #[command(flatten)]
    Account(AccountCommand),

    #[command(flatten)]
    Diagnostics(DiagnosticsCommand),

    /// Debug a source in an editor (provisional; not part of the documented commands yet)
    #[command(hide = true, disable_help_subcommand = true)]
    Debugger {
        #[command(subcommand)]
        command: DebuggerCommand,
    },
}

// ============================================================
// Workspace
// ============================================================

#[derive(Subcommand, Debug)]
pub enum WorkspaceCommand {
    /// Initialize an atc workspace
    Init,
}

// ============================================================
// Configuration
// ============================================================

#[derive(Subcommand, Debug)]
pub enum ConfigurationCommand {
    /// Manage global configuration
    Config {
        #[command(subcommand)]
        command: ConfigCommand,
    },
}

#[derive(Subcommand, Debug)]
pub enum ConfigCommand {
    /// Create the global config file without changing built-in defaults
    Init,
}

// ============================================================
// Contest
// ============================================================

#[derive(Subcommand, Debug)]
pub enum ContestCommand {
    /// Create a contest workspace
    New {
        contest: String,

        #[arg(short = 'l', long)]
        language: Option<Language>,
    },

    /// Open or create a contest
    #[command(alias = "c")]
    Contest { contest_id: String },

    /// Refresh contest metadata and samples
    Refresh {
        #[arg(short, long)]
        contest: Option<String>,

        /// Re-fetch official data even when local data is healthy
        #[arg(short, long)]
        force: bool,

        /// Refresh contests in the current Workspace
        #[arg(long, conflicts_with = "contest")]
        all: bool,

        /// Show the local refresh plan without downloading or writing data
        #[arg(long, requires = "all")]
        dry_run: bool,

        /// Allow batch refresh in a non-interactive environment
        #[arg(long, requires = "all")]
        yes: bool,
    },

    /// Migrate a contest and preserve its previous data
    Migrate(MigrateArgs),
}

#[derive(Args, Debug)]
pub struct MigrateArgs {
    #[arg(short, long)]
    pub contest: Option<String>,

    /// Migrate contests in the current Workspace with one confirmation
    #[arg(long, conflicts_with = "contest")]
    pub all: bool,

    /// Show the local migration plan without downloading or writing data
    #[arg(long)]
    pub dry_run: bool,

    /// Approve the migration without prompting
    #[arg(long)]
    pub yes: bool,
}

// ============================================================
// Run & Test
// ============================================================

#[derive(Subcommand, Debug)]
pub enum RunTestCommand {
    /// Run samples and the saved stress regression
    Test {
        problem: String,

        #[arg(short = 'c', long)]
        contest: Option<String>,

        #[arg(short = 'l', long = "language")]
        language: Option<Language>,

        #[arg(short, long)]
        debug: bool,
    },

    /// Watch sources and run tests
    Watch {
        #[arg(short = 'c', long)]
        contest: Option<String>,

        #[arg(long)]
        plain: bool,
    },

    /// Find counterexamples with stress testing
    Stress(StressArgs),

    /// Submit a solution to AtCoder
    Submit {
        problem: String,

        #[arg(short = 'c', long)]
        contest: Option<String>,

        #[arg(short = 'l', long = "language")]
        language: Option<Language>,

        /// Override the Python submission runtime
        #[arg(long)]
        runtime: Option<PythonRuntime>,
    },
}

#[derive(Args, Debug)]
#[command(
    args_conflicts_with_subcommands = true,
    subcommand_negates_reqs = true,
    disable_help_subcommand = true
)]
pub struct StressArgs {
    #[command(subcommand)]
    pub command: Option<StressSubcommand>,

    #[command(flatten)]
    pub run: StressRunArgs,
}

#[derive(Subcommand, Debug)]
pub enum StressSubcommand {
    /// Initialize generator and brute-force helper files
    Init(StressInitArgs),
}

#[derive(Args, Debug)]
pub struct StressInitArgs {
    pub problem: String,

    #[arg(short = 'c', long)]
    pub contest: Option<String>,
}

#[derive(Args, Debug)]
pub struct StressRunArgs {
    #[arg(required = true, value_parser = parse_stress_run_problem)]
    pub problem: Option<String>,

    #[arg(short = 'c', long)]
    pub contest: Option<String>,

    #[arg(short = 'l', long = "language")]
    pub language: Option<Language>,

    #[arg(short, long)]
    pub debug: bool,

    #[arg(long, conflicts_with = "forever")]
    pub count: Option<NonZeroU64>,

    #[arg(long, conflicts_with = "count")]
    pub forever: bool,

    #[arg(long)]
    pub seed: Option<u64>,
}

fn parse_stress_run_problem(value: &str) -> Result<String, String> {
    if value == "init" {
        return Err("`init` is reserved for `atc stress init <PROBLEM>`".to_string());
    }

    Ok(value.to_string())
}

// ============================================================
// Files
// ============================================================

#[derive(Subcommand, Debug)]
pub enum FileCommand {
    /// Create a source file
    Create {
        name: String,

        #[arg(short = 'l', long)]
        language: Option<Language>,
    },

    /// Read local source and problem metadata as JSON
    Source(SourceArgs),

    /// Manage source templates
    Template {
        #[command(subcommand)]
        command: TemplateCommand,
    },
}

#[derive(Args, Debug)]
#[command(
    group(clap::ArgGroup::new("problem").required(true).args(["index", "task_id"])),
    override_usage = "atc source <CONTEST_ID> <INDEX> --json [OPTIONS]\n       atc source <CONTEST_ID> --task-id <TASK_ID> --json [OPTIONS]"
)]
pub struct SourceArgs {
    /// AtCoder contest ID
    pub contest_id: String,

    /// Problem index as shown in the contest
    pub index: Option<String>,

    /// Exact AtCoder task ID from contest metadata
    #[arg(long)]
    pub task_id: Option<String>,

    /// Workspace root (defaults to the current working directory)
    #[arg(long, value_name = "ROOT")]
    pub workspace: Option<PathBuf>,

    /// Select a source language (cpp or python)
    #[arg(short = 'l', long)]
    pub language: Option<Language>,

    /// Output a schema-versioned JSON object
    #[arg(long = "json", required = true, action = clap::ArgAction::SetTrue)]
    _json: bool,
}

#[derive(Subcommand, Debug)]
pub enum TemplateCommand {
    /// Initialize active user source templates from the built-ins
    Init { language: Option<Language> },
}

// ============================================================
// Account
// ============================================================

#[derive(Subcommand, Debug)]
pub enum AccountCommand {
    /// Check AtCoder authentication
    Login,
}

// ============================================================
// Diagnostics
// ============================================================

#[derive(Subcommand, Debug)]
pub enum DiagnosticsCommand {
    /// Diagnose the local atc environment
    Doctor,
}

// ============================================================
// Debugger (provisional)
// ============================================================

#[derive(Subcommand, Debug)]
pub enum DebuggerCommand {
    /// Debug one source with the input of one sample in VS Code
    Start(DebuggerStartArgs),

    /// Run the debug adapter of a session (started by the editor extension)
    #[command(hide = true)]
    AdapterHost {
        #[arg(long)]
        session: String,

        /// The editor window that claimed the session
        #[arg(long)]
        instance: String,

        /// How many adapters the window has started in this session, including this one
        #[arg(long)]
        start: std::num::NonZeroU32,
    },

    /// Guard the process group of a debugged program (started by the debug adapter)
    #[command(hide = true)]
    GroupGuard(GroupGuardArgs),

    /// Report as JSON whether a session can be debugged (used by the editor extension)
    #[command(hide = true)]
    Check {
        #[arg(long)]
        session: String,
    },

    /// Create and check the state directory of the debugger, and report it as JSON (used by the
    /// editor extension on Windows)
    #[command(hide = true)]
    State,
}

#[derive(Args, Debug)]
pub struct DebuggerStartArgs {
    pub problem: String,

    /// Number of the sample whose input is used, counted from 1
    #[arg(long, value_name = "N")]
    pub sample: NonZeroUsize,

    /// File name of the source in the contest directory (defaults to the primary C++ source)
    #[arg(long, value_name = "FILE")]
    pub source: Option<String>,

    #[arg(short = 'c', long)]
    pub contest: Option<String>,
}

#[derive(Args, Debug)]
pub struct GroupGuardArgs {
    #[arg(long)]
    pub session: String,

    #[arg(long)]
    pub generation: u32,

    #[arg(long)]
    pub nonce: String,

    #[arg(long)]
    pub pid: i32,

    #[arg(long)]
    pub start_seconds: u64,

    #[arg(long)]
    pub start_microseconds: u64,
}

fn render_category<T: Subcommand>(title: &str, command_tree: &ClapCommand) -> String {
    let category = T::augment_subcommands(ClapCommand::new("category"));

    let mut out = String::new();
    out.push_str(title);
    out.push('\n');

    for category_subcommand in category.get_subcommands() {
        let subcommand = command_tree
            .find_subcommand(category_subcommand.get_name())
            .expect("flattened subcommand should exist in the top-level command");

        if subcommand.is_hide_set() {
            continue;
        }

        let name = subcommand.get_name();
        let about = subcommand
            .get_about()
            .map(ToString::to_string)
            .unwrap_or_default();

        out.push_str(&format!("  {name:<10}{about}\n"));
    }

    out
}

fn render_help_command(command_tree: &ClapCommand) -> String {
    let Some(help) = command_tree
        .find_subcommand("help")
        .filter(|help| !help.is_hide_set())
    else {
        return String::new();
    };

    let about = help
        .get_about()
        .map(ToString::to_string)
        .unwrap_or_default();

    format!("Help\n  {:<10}{about}\n", help.get_name())
}

fn render_help(command_tree: &ClapCommand, color: bool) -> String {
    let command_name = command_tree.get_name();
    let (gray, reset) = if color { (GRAY, RESET) } else { ("", "") };

    format!(
        "{ASCII_LOGO}
{gray}Fast AtCoder workflow from your terminal.{reset}

Usage:
  {command_name} [options] [command]

{}

{}

{}

{}

{}

{}

{}

{}

Options
  -h, --help       Show help
  -V, --version    Show version
",
        render_category::<WorkspaceCommand>("Workspace", command_tree).trim_end(),
        render_category::<ConfigurationCommand>("Configuration", command_tree).trim_end(),
        render_category::<ContestCommand>("Contest", command_tree).trim_end(),
        render_category::<RunTestCommand>("Run & Test", command_tree).trim_end(),
        render_category::<FileCommand>("Files", command_tree).trim_end(),
        render_category::<AccountCommand>("Account", command_tree).trim_end(),
        render_category::<DiagnosticsCommand>("Diagnostics", command_tree).trim_end(),
        render_help_command(command_tree).trim_end(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::{ColorChoice, error::ErrorKind};

    #[test]
    fn no_subcommand_parses_as_application_dispatch() {
        let cli = Cli::try_parse_from(["atc"]).expect("no subcommand should select Home");

        assert!(cli.command.is_none());
    }

    #[test]
    fn custom_help_matches_visible_top_level_commands_and_option_scope() {
        let mut command_tree = <Cli as CommandFactory>::command();
        command_tree.build();
        let help = render_help(&command_tree, false);

        assert!(!help.contains('\x1b'));
        assert!(render_help(&command_tree, true).contains(GRAY));

        for subcommand in command_tree
            .get_subcommands()
            .filter(|subcommand| !subcommand.is_hide_set())
        {
            let occurrences = help
                .lines()
                .filter(|line| line.split_whitespace().next() == Some(subcommand.get_name()))
                .count();

            assert_eq!(
                occurrences,
                1,
                "visible clap subcommand {:?} should appear exactly once in custom help",
                subcommand.get_name()
            );
        }

        assert!(help.contains("  atc [options] [command]"));
        assert!(!help.contains("  atc <command> [options]"));
        assert!(help.contains("test      Run samples and the saved stress regression"));
        assert!(help.contains("init      Initialize an atc workspace"));
        assert!(help.contains("config    Manage global configuration"));
        assert!(help.contains("template  Manage source templates"));
        assert!(help.contains("doctor    Diagnose the local atc environment"));

        let mut stress = command_tree
            .find_subcommand("stress")
            .expect("stress subcommand should exist")
            .clone();
        let stress_help = stress.render_long_help().to_string();
        assert!(stress_help.contains("Usage: atc stress [OPTIONS] <PROBLEM>"));
        assert!(stress_help.contains("atc stress <COMMAND>"));
        assert!(stress_help.contains("init"));
        for option in ["--count", "--forever", "--seed"] {
            assert!(stress_help.contains(option));
        }

        let mut init = stress
            .find_subcommand("init")
            .expect("stress init subcommand should exist")
            .clone();
        let init_help = init.render_long_help().to_string();
        assert!(init_help.contains("Usage: atc stress init [OPTIONS] <PROBLEM>"));
        assert!(init_help.contains("-c, --contest <CONTEST>"));
        for run_option in ["--language", "--debug", "--count", "--forever", "--seed"] {
            assert!(!init_help.contains(run_option));
        }
    }

    #[test]
    fn plain_top_level_help_matches_the_command_list() {
        let mut command_tree = <Cli as CommandFactory>::command();
        command_tree.build();
        let help = render_help(&command_tree, false);
        let expected_after_logo = concat!(
            "\nFast AtCoder workflow from your terminal.\n",
            "\n",
            "Usage:\n",
            "  atc [options] [command]\n",
            "\n",
            "Workspace\n",
            "  init      Initialize an atc workspace\n",
            "\n",
            "Configuration\n",
            "  config    Manage global configuration\n",
            "\n",
            "Contest\n",
            "  new       Create a contest workspace\n",
            "  contest   Open or create a contest\n",
            "  refresh   Refresh contest metadata and samples\n",
            "  migrate   Migrate a contest and preserve its previous data\n",
            "\n",
            "Run & Test\n",
            "  test      Run samples and the saved stress regression\n",
            "  watch     Watch sources and run tests\n",
            "  stress    Find counterexamples with stress testing\n",
            "  submit    Submit a solution to AtCoder\n",
            "\n",
            "Files\n",
            "  create    Create a source file\n",
            "  source    Read local source and problem metadata as JSON\n",
            "  template  Manage source templates\n",
            "\n",
            "Account\n",
            "  login     Check AtCoder authentication\n",
            "\n",
            "Diagnostics\n",
            "  doctor    Diagnose the local atc environment\n",
            "\n",
            "Help\n",
            "  help      Print this message or the help of the given subcommand(s)\n",
            "\n",
            "Options\n",
            "  -h, --help       Show help\n",
            "  -V, --version    Show version\n",
        );

        assert_eq!(help, format!("{ASCII_LOGO}{expected_after_logo}"));
    }

    #[test]
    fn parses_doctor_without_additional_arguments_or_flags() {
        let cli = Cli::try_parse_from(["atc", "doctor"]).unwrap();
        assert!(matches!(
            cli.command.unwrap(),
            Command::Diagnostics(DiagnosticsCommand::Doctor)
        ));

        for args in [
            &["atc", "doctor", "extra"][..],
            &["atc", "doctor", "--fix"][..],
            &["atc", "doctor", "--json"][..],
        ] {
            assert!(Cli::try_parse_from(args).is_err());
        }
    }

    #[test]
    fn parses_init_without_arguments() {
        let cli = Cli::try_parse_from(["atc", "init"]).unwrap();

        assert!(matches!(
            cli.command.unwrap(),
            Command::Workspace(WorkspaceCommand::Init)
        ));
        assert!(Cli::try_parse_from(["atc", "init", "extra"]).is_err());
    }

    #[test]
    fn parses_only_the_supported_config_init_shape() {
        let cli = Cli::try_parse_from(["atc", "config", "init"]).unwrap();

        assert!(matches!(
            cli.command.unwrap(),
            Command::Configuration(ConfigurationCommand::Config {
                command: ConfigCommand::Init,
            })
        ));

        for args in [
            &["atc", "config", "init", "extra"][..],
            &["atc", "config", "init", "--force"][..],
            &["atc", "config", "path"][..],
            &["atc", "config", "example"][..],
            &["atc", "config", "defaults"][..],
            &["atc", "config", "list"][..],
        ] {
            assert!(
                Cli::try_parse_from(args).is_err(),
                "unexpectedly accepted {args:?}"
            );
        }
    }

    #[test]
    fn config_help_is_coherent_at_each_level() {
        for args in [
            &["atc", "--help"][..],
            &["atc", "config", "--help"][..],
            &["atc", "config", "init", "--help"][..],
        ] {
            let error = Cli::command()
                .try_get_matches_from(args)
                .expect_err("help should stop in clap");
            assert_eq!(error.kind(), ErrorKind::DisplayHelp);
            assert_eq!(error.exit_code(), 0);
            assert!(!error.use_stderr());
        }

        let missing_subcommand = Cli::command()
            .try_get_matches_from(["atc", "config"])
            .expect_err("config without a subcommand should stop in clap");
        assert_eq!(
            missing_subcommand.kind(),
            ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand
        );
        assert_eq!(missing_subcommand.exit_code(), 2);
        assert!(missing_subcommand.use_stderr());

        let mut command = Cli::command();
        let config = command
            .find_subcommand_mut("config")
            .expect("config subcommand should exist");
        let config_help = config.render_long_help().to_string();
        assert!(config_help.contains("Manage global configuration"));
        assert!(config_help.contains("config <COMMAND>"));
        assert!(config_help.contains("init"));

        let init = config
            .find_subcommand_mut("init")
            .expect("config init subcommand should exist");
        let init_help = init.render_long_help().to_string();
        assert!(
            init_help.contains("Create the global config file without changing built-in defaults")
        );
        assert!(init_help.contains("Usage: init"));
        for unrelated in ["--force", "--debug", "--language", "--count", "--forever"] {
            assert!(!init_help.contains(unrelated));
        }
    }

    #[test]
    fn clap_help_and_errors_keep_their_exit_and_stream_behavior() {
        for (args, kind, exit_code, use_stderr) in [
            (&["atc", "--help"][..], ErrorKind::DisplayHelp, 0, false),
            (
                &["atc", "--version"][..],
                ErrorKind::DisplayVersion,
                0,
                false,
            ),
            (
                &["atc", "unknown"][..],
                ErrorKind::InvalidSubcommand,
                2,
                true,
            ),
            (
                &["atc", "test"][..],
                ErrorKind::MissingRequiredArgument,
                2,
                true,
            ),
            (
                &["atc", "test", "A", "--unknown"][..],
                ErrorKind::UnknownArgument,
                2,
                true,
            ),
        ] {
            let error = Cli::command()
                .color(ColorChoice::Never)
                .try_get_matches_from(args)
                .expect_err("case should stop in clap");

            assert_eq!(error.kind(), kind, "unexpected error kind for {args:?}");
            assert_eq!(
                error.exit_code(),
                exit_code,
                "unexpected exit code for {args:?}"
            );
            assert_eq!(
                error.use_stderr(),
                use_stderr,
                "unexpected output stream for {args:?}"
            );
            assert!(
                !error.render().to_string().contains('\x1b'),
                "non-colored output contained an ANSI escape for {args:?}"
            );
        }

        assert_eq!(
            Cli::command()
                .try_get_matches_from(["atc", "test", "A", "--version"])
                .expect_err("version is scoped to the root command")
                .kind(),
            ErrorKind::UnknownArgument
        );
    }

    #[test]
    fn parses_new_contest_and_optional_language() {
        let cli = Cli::try_parse_from(["atc-rs", "new", "abc466"]).unwrap();
        assert!(matches!(
            cli.command.unwrap(),
            Command::Contest(ContestCommand::New {
                contest,
                language: None,
            }) if contest == "abc466"
        ));

        let cli = Cli::try_parse_from(["atc-rs", "new", "abc466", "-l", "python"]).unwrap();
        assert!(matches!(
            cli.command.unwrap(),
            Command::Contest(ContestCommand::New {
                contest,
                language: Some(Language::Python),
            }) if contest == "abc466"
        ));

        let cli = Cli::try_parse_from(["atc-rs", "new", "abc466", "--language", "cpp"]).unwrap();
        assert!(matches!(
            cli.command.unwrap(),
            Command::Contest(ContestCommand::New {
                contest,
                language: Some(Language::Cpp),
            }) if contest == "abc466"
        ));
    }

    #[test]
    fn parses_refresh_with_and_without_contest_override() {
        let cli =
            Cli::try_parse_from(["atc", "refresh"]).expect("refresh without override should parse");

        assert!(matches!(
            cli.command.unwrap(),
            Command::Contest(ContestCommand::Refresh {
                contest: None,
                force: false,
                all: false,
                dry_run: false,
                yes: false,
            })
        ));

        let cli = Cli::try_parse_from(["atc", "refresh", "-c", "abc466"])
            .expect("refresh with override should parse");

        assert!(matches!(
            cli.command.unwrap(),
            Command::Contest(ContestCommand::Refresh {
                contest: Some(contest),
                force: false,
                all: false,
                dry_run: false,
                yes: false,
            }) if contest == "abc466"
        ));

        let cli = Cli::try_parse_from(["atc", "refresh", "-c", "abc350", "-f"])
            .expect("forced refresh should parse");

        assert!(matches!(
            cli.command.unwrap(),
            Command::Contest(ContestCommand::Refresh {
                contest: Some(contest),
                force: true,
                all: false,
                dry_run: false,
                yes: false,
            }) if contest == "abc350"
        ));

        let cli = Cli::try_parse_from(["atc", "refresh", "-f"])
            .expect("forced refresh without an override should parse");

        assert!(matches!(
            cli.command.unwrap(),
            Command::Contest(ContestCommand::Refresh {
                contest: None,
                force: true,
                all: false,
                dry_run: false,
                yes: false,
            })
        ));

        let cli = Cli::try_parse_from(["atc", "refresh", "--contest", "abc350", "--force"])
            .expect("long forced refresh options should parse");

        assert!(matches!(
            cli.command.unwrap(),
            Command::Contest(ContestCommand::Refresh {
                contest: Some(contest),
                force: true,
                all: false,
                dry_run: false,
                yes: false,
            }) if contest == "abc350"
        ));

        let mut command = Cli::command();
        let refresh = command
            .find_subcommand_mut("refresh")
            .expect("refresh subcommand should exist");

        let help = refresh.render_long_help().to_string();

        assert!(help.contains("-f, --force"));
        assert!(help.contains("Re-fetch official data even when local data is healthy"));
    }

    #[test]
    fn parses_test_problem_and_optional_language() {
        for problem in ["A", "a"] {
            let cli = Cli::try_parse_from(["atc-rs", "test", problem]).unwrap();

            assert!(matches!(
                cli.command.unwrap(),
                Command::RunTest(RunTestCommand::Test {
                    problem: parsed,
                    contest: None,
                    language: None,
                    debug: false,
                }) if parsed == problem
            ));
        }

        let cli = Cli::try_parse_from(["atc-rs", "test", "A", "-l", "python"]).unwrap();

        assert!(matches!(
            cli.command.unwrap(),
            Command::RunTest(RunTestCommand::Test {
                problem,
                contest: None,
                language: Some(Language::Python),
                debug: false,
            }) if problem == "A"
        ));

        let cli = Cli::try_parse_from(["atc-rs", "test", "A", "--debug"]).unwrap();

        assert!(matches!(
            cli.command.unwrap(),
            Command::RunTest(RunTestCommand::Test {
                problem,
                contest: None,
                language: None,
                debug: true,
            }) if problem == "A"
        ));
    }

    #[test]
    fn parses_submit_problem_and_optional_language() {
        let cli = Cli::try_parse_from(["atc", "submit", "A"]).unwrap();
        assert!(matches!(
            cli.command.unwrap(),
            Command::RunTest(RunTestCommand::Submit {
                problem,
                contest: None,
                language: None,
                runtime: None,
            }) if problem == "A"
        ));

        for (argument, expected) in [("cpp", Language::Cpp), ("python", Language::Python)] {
            let cli = Cli::try_parse_from(["atc", "submit", "A", "-l", argument]).unwrap();
            assert!(matches!(
                cli.command.unwrap(),
                Command::RunTest(RunTestCommand::Submit {
                    problem,
                    contest: None,
                    language: Some(language),
                    runtime: None,
                }) if problem == "A" && language == expected
            ));
        }

        for (argument, expected) in [
            ("cpython", PythonRuntime::CPython),
            ("pypy", PythonRuntime::PyPy),
        ] {
            let cli = Cli::try_parse_from(["atc", "submit", "A", "--runtime", argument]).unwrap();
            assert!(matches!(
                cli.command.unwrap(),
                Command::RunTest(RunTestCommand::Submit {
                    problem,
                    contest: None,
                    language: None,
                    runtime: Some(runtime),
                }) if problem == "A" && runtime == expected
            ));
        }
    }

    #[test]
    fn submit_rejects_missing_problem_and_unsupported_languages() {
        assert!(Cli::try_parse_from(["atc", "submit"]).is_err());
        for language in ["rust", "py", "6017"] {
            assert!(Cli::try_parse_from(["atc", "submit", "A", "-l", language]).is_err());
        }
        assert!(Cli::try_parse_from(["atc", "submit", "A", "--runtime", "rust"]).is_err());
    }

    #[test]
    fn submit_help_documents_problem_and_language_options() {
        let mut command = Cli::command();
        let submit = command
            .find_subcommand_mut("submit")
            .expect("submit subcommand should exist");
        let help = submit.render_long_help().to_string();

        assert!(help.contains("Submit a solution to AtCoder"));
        assert!(help.contains("submit [OPTIONS] <PROBLEM>"));
        assert!(help.contains("-l, --language <LANGUAGE>"));
        assert!(help.contains("-c, --contest <CONTEST>"));
        assert!(help.contains("--runtime <RUNTIME>"));
    }

    #[test]
    fn test_language_rejects_unsupported_alias() {
        assert!(Cli::try_parse_from(["atc-rs", "test", "A", "-l", "py"]).is_err());
    }

    #[test]
    fn parses_stress_options() {
        let cli = Cli::try_parse_from(["atc-rs", "stress", "A"]).unwrap();
        let Some(Command::RunTest(RunTestCommand::Stress(args))) = cli.command else {
            panic!("expected stress command");
        };
        assert!(args.command.is_none());
        assert_eq!(args.run.problem.as_deref(), Some("A"));
        assert_eq!(args.run.contest, None);
        assert_eq!(args.run.language, None);
        assert!(!args.run.debug);
        assert_eq!(args.run.count, None);
        assert!(!args.run.forever);
        assert_eq!(args.run.seed, None);

        let cli = Cli::try_parse_from([
            "atc-rs", "stress", "B", "-c", "abc466", "-l", "cpp", "--debug", "--count", "1000",
            "--seed", "42",
        ])
        .unwrap();

        let Some(Command::RunTest(RunTestCommand::Stress(args))) = cli.command else {
            panic!("expected stress command");
        };
        assert!(args.command.is_none());
        assert_eq!(args.run.problem.as_deref(), Some("B"));
        assert_eq!(args.run.contest.as_deref(), Some("abc466"));
        assert_eq!(args.run.language, Some(Language::Cpp));
        assert!(args.run.debug);
        assert_eq!(args.run.count.map(NonZeroU64::get), Some(1000));
        assert!(!args.run.forever);
        assert_eq!(args.run.seed, Some(42));
    }

    #[test]
    fn stress_count_and_forever_are_exclusive_and_count_must_be_nonzero() {
        assert!(
            Cli::try_parse_from(["atc-rs", "stress", "A", "--count", "10", "--forever"]).is_err()
        );
        assert!(Cli::try_parse_from(["atc-rs", "stress", "A", "--count", "0"]).is_err());

        let cli = Cli::try_parse_from(["atc-rs", "stress", "A", "--forever"]).unwrap();
        let Some(Command::RunTest(RunTestCommand::Stress(args))) = cli.command else {
            panic!("expected stress command");
        };
        assert!(args.run.forever);
        assert_eq!(args.run.count, None);
    }

    #[test]
    fn parses_stress_init_and_reserves_init_as_the_first_token() {
        let cli = Cli::try_parse_from(["atc", "stress", "init", "A"]).unwrap();
        let Some(Command::RunTest(RunTestCommand::Stress(args))) = cli.command else {
            panic!("expected stress command");
        };
        assert!(args.run.problem.is_none());
        assert!(matches!(
            args.command,
            Some(StressSubcommand::Init(StressInitArgs {
                problem,
                contest: None,
            })) if problem == "A"
        ));

        let cli =
            Cli::try_parse_from(["atc", "stress", "init", "a", "--contest", "abc466"]).unwrap();
        let Some(Command::RunTest(RunTestCommand::Stress(args))) = cli.command else {
            panic!("expected stress command");
        };
        assert!(matches!(
            args.command,
            Some(StressSubcommand::Init(StressInitArgs {
                problem,
                contest: Some(contest),
            })) if problem == "a" && contest == "abc466"
        ));

        assert!(Cli::try_parse_from(["atc", "stress", "init"]).is_err());
    }

    #[test]
    fn stress_init_rejects_run_options_in_every_position() {
        for suffix in [
            &["--count", "10"][..],
            &["--forever"][..],
            &["--seed", "1"][..],
            &["--language", "cpp"][..],
            &["--debug"][..],
        ] {
            let mut args = vec!["atc", "stress", "init", "A"];
            args.extend_from_slice(suffix);
            assert!(
                Cli::try_parse_from(&args).is_err(),
                "run option leaked into init mode: {args:?}"
            );
        }

        for prefix in [
            &["--count", "10"][..],
            &["--forever"][..],
            &["--seed", "1"][..],
            &["--language", "cpp"][..],
            &["--debug"][..],
            &["--contest", "abc466"][..],
        ] {
            let mut args = vec!["atc", "stress"];
            args.extend_from_slice(prefix);
            args.extend_from_slice(&["init", "A"]);
            assert!(
                Cli::try_parse_from(&args).is_err(),
                "parent option leaked into init mode: {args:?}"
            );
        }

        for prefix in [
            &["--count", "10"][..],
            &["--forever"][..],
            &["--seed", "1"][..],
            &["--language", "cpp"][..],
            &["--debug"][..],
            &["--contest", "abc466"][..],
        ] {
            let mut args = vec!["atc", "stress"];
            args.extend_from_slice(prefix);
            args.push("init");
            assert!(
                Cli::try_parse_from(&args).is_err(),
                "parent option made reserved `init` a run problem: {args:?}"
            );
        }
    }

    #[test]
    fn stress_help_modes_are_unambiguous_without_reserving_help() {
        let cli = Cli::try_parse_from(["atc", "stress", "help"]).unwrap();
        let Some(Command::RunTest(RunTestCommand::Stress(args))) = cli.command else {
            panic!("expected stress command");
        };
        assert!(args.command.is_none());
        assert_eq!(args.run.problem.as_deref(), Some("help"));

        for args in [
            &["atc", "stress", "--help"][..],
            &["atc", "stress", "init", "--help"][..],
        ] {
            let error = Cli::command()
                .try_get_matches_from(args)
                .expect_err("help should stop in clap");
            assert_eq!(error.kind(), ErrorKind::DisplayHelp);
            assert_eq!(error.exit_code(), 0);
            assert!(!error.use_stderr());
        }
    }

    #[test]
    fn parses_create_name_and_optional_language() {
        let cli = Cli::try_parse_from(["atc-rs", "create", "A"]).unwrap();

        assert!(matches!(
            cli.command.unwrap(),
            Command::Files(FileCommand::Create {
                name,
                language: None,
            }) if name == "A"
        ));

        let cli = Cli::try_parse_from(["atc-rs", "create", "main", "-l", "python"]).unwrap();

        assert!(matches!(
            cli.command.unwrap(),
            Command::Files(FileCommand::Create {
                name,
                language: Some(Language::Python),
            }) if name == "main"
        ));

        assert!(Cli::try_parse_from(["atc-rs", "create", "A", "-l", "py"]).is_err());
    }

    #[test]
    fn parses_template_init_with_optional_canonical_language() {
        let cli = Cli::try_parse_from(["atc", "template", "init"]).unwrap();
        assert!(matches!(
            cli.command.unwrap(),
            Command::Files(FileCommand::Template {
                command: TemplateCommand::Init { language: None },
            })
        ));

        for (argument, expected) in [("cpp", Language::Cpp), ("python", Language::Python)] {
            let cli = Cli::try_parse_from(["atc", "template", "init", argument]).unwrap();
            assert!(matches!(
                cli.command.unwrap(),
                Command::Files(FileCommand::Template {
                    command: TemplateCommand::Init {
                        language: Some(language),
                    },
                }) if language == expected
            ));
        }
    }

    #[test]
    fn template_init_rejects_unsupported_shapes_and_unrelated_options() {
        for args in [
            &["atc", "template", "init", "py"][..],
            &["atc", "template", "init", "rust"][..],
            &["atc", "template", "init", "cpp", "python"][..],
            &["atc", "template", "cpp"][..],
            &["atc", "template", "init", "--debug"][..],
            &["atc", "template", "init", "--language", "cpp"][..],
        ] {
            assert!(
                Cli::try_parse_from(args).is_err(),
                "unexpectedly accepted {args:?}"
            );
        }
    }

    #[test]
    fn template_help_is_coherent_at_each_level() {
        for args in [
            &["atc", "--help"][..],
            &["atc", "template", "--help"][..],
            &["atc", "template", "init", "--help"][..],
        ] {
            let error = Cli::command()
                .try_get_matches_from(args)
                .expect_err("help should stop in clap");
            assert_eq!(error.kind(), ErrorKind::DisplayHelp);
            assert_eq!(error.exit_code(), 0);
            assert!(!error.use_stderr());
        }

        let mut command = Cli::command();
        let template = command
            .find_subcommand_mut("template")
            .expect("template subcommand should exist");
        let template_help = template.render_long_help().to_string();
        assert!(template_help.contains("Manage source templates"));
        assert!(template_help.contains("template <COMMAND>"));
        assert!(template_help.contains("init"));

        let init = template
            .find_subcommand_mut("init")
            .expect("template init subcommand should exist");
        let init_help = init.render_long_help().to_string();
        assert!(init_help.contains("Initialize active user source templates from the built-ins"));
        assert!(init_help.contains("init [LANGUAGE]"));
        for unrelated in ["--debug", "--language", "--count", "--forever", "--seed"] {
            assert!(!init_help.contains(unrelated));
        }
    }

    #[test]
    fn parses_watch_plain_option() {
        let cli = Cli::try_parse_from(["atc-rs", "watch"]).unwrap();

        assert!(matches!(
            cli.command.unwrap(),
            Command::RunTest(RunTestCommand::Watch {
                plain: false,
                contest: None,
            })
        ));

        let cli = Cli::try_parse_from(["atc-rs", "watch", "--plain"]).unwrap();

        assert!(matches!(
            cli.command.unwrap(),
            Command::RunTest(RunTestCommand::Watch {
                plain: true,
                contest: None,
            })
        ));

        let cli = Cli::try_parse_from(["atc-rs", "watch", "-c", "abc466"]).unwrap();

        assert!(matches!(
            cli.command.unwrap(),
            Command::RunTest(RunTestCommand::Watch {
                plain: false,
                contest: Some(contest),
            }) if contest == "abc466"
        ));

        let cli = Cli::try_parse_from(["atc-rs", "watch", "--plain", "-c", "abc466"]).unwrap();

        assert!(matches!(
            cli.command.unwrap(),
            Command::RunTest(RunTestCommand::Watch {
                plain: true,
                contest: Some(contest),
            }) if contest == "abc466"
        ));
    }

    #[test]
    fn parses_test_contest() {
        let cli = Cli::try_parse_from(["atc-rs", "test", "A", "-c", "abc466"]).unwrap();

        assert!(matches!(
            cli.command.unwrap(),
            Command::RunTest(RunTestCommand::Test {
                problem,
                contest: Some(contest),
                language: None,
                debug: false,
            }) if problem == "A" && contest == "abc466"
        ));
    }

    #[test]
    fn parses_contest() {
        let cli = Cli::try_parse_from(["atc-rs", "contest", "abc466"]).unwrap();

        assert!(matches!(
            cli.command.unwrap(),
            Command::Contest(ContestCommand::Contest { contest_id })
                if contest_id == "abc466"
        ));

        let cli = Cli::try_parse_from(["atc-rs", "c", "abc471"]).unwrap();

        assert!(matches!(
            cli.command.unwrap(),
            Command::Contest(ContestCommand::Contest { contest_id })
                if contest_id == "abc471"
        ));
    }

    #[test]
    fn parses_login_without_arguments() {
        let cli = Cli::try_parse_from(["atc-rs", "login"]).unwrap();

        assert!(matches!(
            cli.command.unwrap(),
            Command::Account(AccountCommand::Login)
        ));

        assert!(Cli::try_parse_from(["atc-rs", "login", "extra"]).is_err());
    }

    #[test]
    fn the_provisional_debugger_is_hidden_and_names_a_sample_explicitly() {
        let mut command_tree = <Cli as CommandFactory>::command();
        command_tree.build();
        assert!(!render_help(&command_tree, false).contains("debugger"));

        let cli = Cli::try_parse_from([
            "atc",
            "debugger",
            "start",
            "D",
            "--source",
            "D.retry.cpp",
            "--sample",
            "2",
        ])
        .unwrap();
        let Some(Command::Debugger {
            command: DebuggerCommand::Start(args),
        }) = cli.command
        else {
            panic!("expected the debugger command");
        };
        assert_eq!(args.problem, "D");
        assert_eq!(args.source.as_deref(), Some("D.retry.cpp"));
        assert_eq!(args.sample.get(), 2);
        assert_eq!(args.contest, None);

        for args in [
            &["atc", "debugger"][..],
            &["atc", "debugger", "start", "D"][..],
            &["atc", "debugger", "start", "D", "--sample", "0"][..],
            &["atc", "debugger", "start", "--sample", "1"][..],
        ] {
            assert!(Cli::try_parse_from(args).is_err(), "{args:?}");
        }
    }
}
