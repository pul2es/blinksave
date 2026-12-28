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
        Some("sleep") => sleep(Duration::from_secs(60)),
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
