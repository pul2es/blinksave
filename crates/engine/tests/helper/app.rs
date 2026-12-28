//! Plays Blinksave while the tests replace it. The end of its own file says which version it is,
//! so one build gives the present version and the good and bad new ones.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::sync::Arc;
use std::thread::sleep;
use std::time::Duration;

use blinksave_engine::app_update::{AppUpdater, Next, Setup, Started, how_started, settle};
use blinksave_engine::net::Net;
use blinksave_engine::paths::Paths;

fn main() {
    let exe = std::env::current_exe().expect("own path");
    let program = fs::read(&exe).expect("own file");
    let end = String::from_utf8_lossy(&program[program.len() - 40..]).into_owned();
    let version = end.rsplit('#').next().unwrap_or_default();

    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let started = how_started(args.clone());
    // "swap <limit in ms>"
    let swaps = args.first().is_some_and(|arg| arg == "swap");
    let kind = match &started {
        Started::Normally if swaps => "swaps",
        Started::Normally => "started",
        Started::AfterUpdate(_) => "after update",
        Started::UpdateFailed(_) => "update failed",
    };
    let paths = Paths::from_env();
    let log = paths.local.join("log.txt");
    let log = OpenOptions::new().append(true).create(true).open(log);
    let mut log = log.expect("the log");
    let mut say = |text: &str| {
        // In one piece, as two programs can write at the same time.
        let line = format!("{version}: {text}\n");
        log.write_all(line.as_bytes()).expect("the log");
    };
    say(kind);

    let mut setup = Setup {
        key: fs::read_to_string(paths.local.join("key.pub")).expect("the key"),
        present: if version == "present" {
            "0.1.0"
        } else {
            "0.1.1"
        }
        .into(),
        held: Duration::from_secs(1),
        ..Setup::default()
    };
    if settle(&paths, &exe, &started, &setup) == Next::Leave {
        return;
    }
    let queue = paths.roaming.join("queue.json");
    match version {
        "quits" => return fs::write(queue, "nonsense").expect("the queue"),
        "hangs" => {
            fs::write(queue, "nonsense").expect("the queue");
            let id = std::process::id().to_string();
            fs::write(paths.local.join("hangs.txt"), id).expect("the process id");
            say("hangs");
            return sleep(Duration::from_secs(60));
        }
        _ => {}
    }
    if swaps {
        setup.start = Duration::from_millis(args[1].to_string_lossy().parse().expect("a limit"));
        let updater = AppUpdater::with(&paths, Arc::new(Net::new()), setup);
        let error = match updater.prepare(&exe) {
            Ok(()) => updater.swap_and_restart(),
            Err(error) => error,
        };
        return say(&error.to_string());
    }
    let updater = AppUpdater::with(&paths, Arc::new(Net::new()), setup);
    updater.first_frame(&exe, &started);
    say("works");
}
