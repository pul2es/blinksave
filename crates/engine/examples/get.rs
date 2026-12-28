//! Downloads from the command line, to try the engine with the real tools:
//! `cargo run --example get -- <address> [mp3|m4a|opus|wav|mkv|webm|<height>|<language>|edit]...`
//!
//! `edit` prepares the file for editing, and `skip` leaves that out as soon as it begins.
//! `BLINKSAVE_DATA` must name a folder for the trial; everything goes there, the videos to `saved`.
//! Without an address it goes on with what an earlier trial left. Firefox is never looked at.

use std::env;
use std::path::PathBuf;
use std::process::ExitCode;

use blinksave_engine::api::{Backend, Command, Deleted, Note, Update};
use blinksave_engine::engine::{Engine, Limits, Options};
use blinksave_engine::paths::Paths;
use blinksave_engine::queue::{State, Step};
use blinksave_engine::settings::Settings;
use blinksave_engine::tools::Sources;
use blinksave_engine::ytdlp::{Choice, Container, Kind, SubChoice};

fn main() -> ExitCode {
    let Some(data) = env::var_os("BLINKSAVE_DATA").filter(|data| !data.is_empty()) else {
        eprintln!("Set BLINKSAVE_DATA to a folder for this trial.");
        return ExitCode::FAILURE;
    };
    let mut args: Vec<String> = env::args().skip(1).collect();
    let mut is_there = |word: &str| {
        let before = args.len();
        args.retain(|arg| arg != word);
        args.len() < before
    };
    let (edit, skip) = (is_there("edit"), is_there("skip"));
    let mut args = args.into_iter();
    let link = args.next();
    let engine = Engine::with(Options {
        paths: Paths::from_env(),
        sources: Sources::default(),
        firefox: Vec::new(),
        limits: Limits::default(),
        updater: None,
        recycle: Box::new(|_| Deleted::Not("this is a trial".into())),
    });
    let updates = engine.updates();

    let folder = std::path::absolute(PathBuf::from(data).join("saved"));
    engine.send(Command::Set(Settings {
        folder: folder.unwrap_or_default(),
        start_at_once: link.is_none(),
        prepare_for_editing: edit,
        ..Settings::default()
    }));
    let choice = choice(args);
    if let Some(link) = &link {
        engine.send(Command::Add(vec![link.clone()]));
    }

    let mut failed = false;
    while let Ok(update) = updates.recv_blocking() {
        match update {
            Update::Job(job) => {
                let title = job.media.as_ref().map_or(&job.url, |media| &media.title);
                let total = job.total.map_or("?".into(), |total| total.to_string());
                println!(
                    "{} {:?} {} of {total}  {title}",
                    job.id.0, job.state, job.done
                );
                if let Some(share) = job.prepared {
                    println!("prepared {:.0} %, {:?} left", share * 100.0, job.left);
                }
                match job.state {
                    State::Finishing(Step::Preparing) if skip => {
                        engine.send(Command::SkipPreparing(job.id));
                    }
                    State::Ready if job.group.is_none() => {
                        engine.send(Command::Choose(job.id, choice.clone()));
                        engine.send(Command::Start(job.id));
                    }
                    State::Paused if link.is_none() => engine.send(Command::Resume(job.id)),
                    State::Failed(_) => {
                        failed = true;
                        break;
                    }
                    _ => {}
                }
            }
            Update::Tools(tools) => {
                for tool in tools {
                    println!("{}: {:?} {:?}", tool.tool.name(), tool.version, tool.busy);
                }
            }
            Update::Note(note) => {
                println!("{note:?}");
                if let Note::AllDone(_) | Note::AlreadyThere(_) | Note::NotALink = note {
                    break;
                }
            }
            _ => {}
        }
    }

    let (answer, answered) = async_channel::bounded(1);
    engine.send(Command::Shutdown(answer));
    let _ = answered.recv_blocking();
    if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

fn choice(words: impl Iterator<Item = String>) -> Choice {
    let mut choice = Choice::default();
    for word in words {
        let (kind, container) = match word.as_str() {
            "mp3" => (Kind::Audio, Container::Mp3),
            "m4a" => (Kind::Audio, Container::M4a),
            "opus" => (Kind::Audio, Container::Opus),
            "wav" => (Kind::Audio, Container::Wav),
            "mkv" => (Kind::Video, Container::Mkv),
            "webm" => (Kind::Video, Container::Webm),
            other => {
                match other.parse() {
                    Ok(height) => choice.height = Some(height),
                    Err(_) => choice.subs.push(SubChoice {
                        lang: word,
                        auto: false,
                    }),
                }
                continue;
            }
        };
        choice.kind = kind;
        choice.container = container;
    }
    choice
}
