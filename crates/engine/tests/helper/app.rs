//! Plays Blinksave while the tests replace it. The end of its own file says which version it is,
//! so one build gives the present version and the good and bad new ones.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;
use std::thread::sleep;
use std::time::Duration;

use blinksave_engine::app_update::{AppUpdater, Setup, Started, how_started, started_well};
use blinksave_engine::net::Net;
use blinksave_engine::paths::Paths;

fn main() {
    let exe = std::env::current_exe().expect("own path");
    let program = fs::read(&exe).expect("own file");
    let end = String::from_utf8_lossy(&program[program.len() - 40..]).into_owned();
    let version = end.rsplit('#').next().unwrap_or_default();

    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let started = how_started(args.clone());
    let kind = match &started {
        Started::Normally if args.is_empty() => "started",
        Started::Normally => "swaps",
        Started::AfterUpdate(_) => "after update",
        Started::UpdateFailed(_) => "update failed",
    };
    let paths = Paths::from_env();
    let log = paths.local.join("log.txt");
    let log = OpenOptions::new().append(true).create(true).open(log);
    let mut log = log.expect("the log");
    writeln!(log, "{version}: {kind}").expect("the log");

    let queue = paths.roaming.join("queue.json");
    match (started, version) {
        (Started::AfterUpdate(token), "good") => started_well(&token),
        (Started::AfterUpdate(_), "quits") => fs::write(queue, "nonsense").expect("the queue"),
        (Started::AfterUpdate(_), _) => sleep(Duration::from_secs(60)),
        (Started::Normally, "present") if !args.is_empty() => {
            // "swap <key file> <limit in ms>"
            let setup = Setup {
                key: fs::read_to_string(PathBuf::from(&args[1])).expect("the key"),
                present: "0.1.0".into(),
                start: Duration::from_millis(args[2].to_string_lossy().parse().expect("a limit")),
                held: Duration::from_secs(5),
                ..Setup::default()
            };
            let updater = AppUpdater::with(&paths, Arc::new(Net::new()), setup);
            let error = match updater.prepare(&exe) {
                Ok(()) => updater.swap_and_restart(),
                Err(error) => error,
            };
            writeln!(log, "{version}: {error}").expect("the log");
        }
        _ => {}
    }
}
