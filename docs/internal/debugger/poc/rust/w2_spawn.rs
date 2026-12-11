// DBG0-W2: start g++ the way Rust's std::process::Command does (as atc-rs' runner does),
// to separate compiler-side path limits from Python- or shell-specific behaviour.
//
// Build: rustc --edition 2021 -O w2_spawn.rs -o <outside the repository>\w2_spawn.exe
// Usage: w2_spawn <g++> <cwd> <source> <output>
// Prints one line: exit status, whether the output exists, and the first stderr line.
use std::env;
use std::path::Path;
use std::process::Command;

fn main() {
    let args: Vec<_> = env::args_os().skip(1).collect();
    if args.len() != 4 {
        eprintln!("usage: w2_spawn <g++> <cwd> <source> <output>");
        std::process::exit(2);
    }
    let (gxx, cwd, source, output) = (&args[0], &args[1], &args[2], &args[3]);
    let result = Command::new(gxx)
        .args(["-std=c++23", "-g", "-O0"])
        .arg(source)
        .arg("-o")
        .arg(output)
        .current_dir(cwd)
        .output();
    match result {
        Ok(out) => {
            let stderr = String::from_utf8_lossy(&out.stderr);
            let first = stderr
                .lines()
                .find(|line| line.contains("error") || line.contains("cannot"))
                .unwrap_or("")
                .trim();
            let produced = Path::new(cwd).join(output).is_file();
            println!(
                "exit={} produced={} stderr={}",
                out.status.code().map_or("signal".to_string(), |c| c.to_string()),
                produced,
                first
            );
        }
        Err(error) => println!("spawn-error={error}"),
    }
}
