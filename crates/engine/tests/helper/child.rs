//! Started by the tests as a child process. What it does is its first argument.

use std::io::{Write, stdout};
use std::process::{Command, exit};
use std::thread::sleep;
use std::time::Duration;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        // Starts a child of its own, tells both process ids and stays.
        Some("parent") => {
            println!("{}", std::process::id());
            println!("{}", start_sleeper());
            sleep(Duration::from_secs(60));
        }
        // Prints many lines and is gone at once.
        Some("lines") => {
            print_lines();
            exit(7);
        }
        // The same, but leaves a child behind that holds the pipes.
        Some("orphan") => {
            start_sleeper();
            print_lines();
            exit(7);
        }
        // Tells what reached it: the arguments, two variables and the folder.
        Some("tell") => {
            let var = |name| std::env::var(name).unwrap_or_default();
            let dir = std::env::current_dir().expect("a folder");
            println!("{:?}", &args[1..]);
            println!("{}|{}|{}", var("path"), var("TMP"), dir.display());
            println!("{}", std::io::stdin().lines().count());
        }
        Some("sleep") => sleep(Duration::from_secs(60)),
        // Stands for a tool that is started for the first time. The archive says if it works.
        _ if args.last().is_some_and(|arg| arg.ends_with("-version")) => {
            let this = std::env::current_exe().expect("own path");
            let beside = |name: &str| this.with_file_name(name);
            if let Ok(code) = std::fs::read_to_string(beside("code")) {
                exit(code.parse().expect("a number"));
            }
            // Fails only at the first start.
            if beside("once").exists() && !beside("started").exists() {
                std::fs::write(beside("started"), "").expect("own folder");
                exit(3);
            }
            // As if an antivirus had taken a file away.
            if std::fs::remove_file(beside("vanishing")).is_ok() {
                exit(3);
            }
        }
        _ => exit(2),
    }
}

fn start_sleeper() -> u32 {
    let this = std::env::current_exe().expect("own path");
    let child = Command::new(this).arg("sleep").spawn();
    child.expect("a child of the child").id()
}

fn print_lines() {
    let text: String = (0..10_000).map(|n| format!("line {n}\n")).collect();
    stdout().write_all(text.as_bytes()).expect("an open pipe");
}
