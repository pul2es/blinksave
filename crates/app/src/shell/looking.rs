//! Looks whether saved files are still there, on a thread of its own: a drive
//! in the network can take many seconds to answer.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::mpsc::{Receiver, Sender, channel},
    thread,
    time::Duration,
};

/// A file that another program holds can go a moment later.
const AGAIN: Duration = Duration::from_millis(700);

/// The id of an entry of the history, and its file.
type Wanted = Vec<(u64, PathBuf)>;

/// Each with whether it is there, and the round in which it was asked for.
pub(super) type Answer = (u64, bool, u32);

pub(super) struct Looking {
    ask: Sender<(u32, Wanted)>,
    known: HashMap<u64, (bool, u32)>,
    /// What was known before this round is asked for again. It holds until
    /// then.
    round: u32,
    asked: Vec<u64>,
}

impl Looking {
    /// The answers come through the channel; give them to `hear`.
    pub fn start() -> (Self, async_channel::Receiver<Answer>) {
        let (ask, wanted) = channel();
        let (tell, answers) = async_channel::unbounded();
        // Without the thread every file counts as there; opening it will tell.
        let _ = thread::Builder::new()
            .name("look for files".into())
            .spawn(move || look(&wanted, &tell));
        let looking = Self {
            ask,
            known: HashMap::new(),
            round: 0,
            asked: Vec::new(),
        };
        (looking, answers)
    }

    /// Something may have changed since the last look.
    pub fn look_again(&mut self) {
        self.round += 1;
        self.asked.clear();
    }

    /// Asks for those of these files that nothing is known about. They are the
    /// ones in view.
    pub fn want<'a>(&mut self, files: impl Iterator<Item = (u64, &'a Path)>) {
        let new = |(id, _): &(u64, &Path)| {
            let known = self.known.get(id);
            known.is_none_or(|(_, round)| *round != self.round)
        };
        let wanted: Vec<_> = files.filter(new).collect();
        if wanted.is_empty() || wanted.iter().all(|(id, _)| self.asked.contains(id)) {
            return;
        }
        self.asked = wanted.iter().map(|(id, _)| *id).collect();
        let wanted = wanted
            .into_iter()
            .map(|(id, file)| (id, file.to_path_buf()))
            .collect();
        let _ = self.ask.send((self.round, wanted));
    }

    /// Says whether this is news.
    pub fn hear(&mut self, (id, there, round): Answer) -> bool {
        let before = self.known.insert(id, (there, round));
        before.is_none_or(|(before, _)| before) != there
    }

    /// Only a file that was looked for in vain is missing.
    pub fn is_missing(&self, id: u64) -> bool {
        self.known.get(&id).is_some_and(|(there, _)| !there)
    }

    /// Entries that are gone need no answer any more.
    pub fn keep(&mut self, stays: impl Fn(u64) -> bool) {
        self.known.retain(|id, _| stays(*id));
    }
}

fn look(wanted: &Receiver<(u32, Wanted)>, tell: &async_channel::Sender<Answer>) {
    while let Ok(mut request) = wanted.recv() {
        let mut next = 0;
        loop {
            // The newest request holds all that is in view now.
            if let Some(newer) = wanted.try_iter().last() {
                (request, next) = (newer, 0);
            }
            let (round, files) = &request;
            let Some((id, file)) = files.get(next) else {
                break;
            };
            if tell.try_send((*id, file.is_file(), *round)).is_err() {
                return;
            }
            next += 1;
        }
    }
}

/// Whether the file went away. Tells once.
pub(super) fn went_away(file: PathBuf) -> async_channel::Receiver<bool> {
    let (tell, answer) = async_channel::bounded(1);
    let look = move || {
        if file.exists() {
            thread::sleep(AGAIN);
        }
        let _ = tell.try_send(!file.exists());
    };
    // Without the thread the channel closes, which is no answer.
    let _ = thread::Builder::new()
        .name("deleted file".into())
        .spawn(look);
    answer
}
