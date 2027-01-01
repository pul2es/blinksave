//! What a saved file can be asked for, in Downloads and in the history.

use std::path::PathBuf;

use gpui::Context;

use super::Shell;
use crate::platform::{Outcome, open_file, open_folder, show_in_folder};

impl Shell {
    /// The first of these that is there.
    pub fn open_file(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        self.tell_failure(open_file(paths), "Couldn't open the file", cx);
    }

    pub fn open_folder(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.tell_failure(open_folder(path), "Couldn't open the folder", cx);
    }

    /// Opens its folder with the file selected. Of several it is the first that is there.
    pub fn show_in_folder(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        self.tell_failure(show_in_folder(paths), "Couldn't show the file", cx);
    }

    /// A message only if it goes wrong: else the result is there to see.
    fn tell_failure(&self, outcome: Outcome, what: &'static str, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            if let Ok(Err(reason)) = outcome.recv().await {
                let _ = this.update(cx, |this, cx| {
                    this.show_toast(format!("{what}: {reason}"), None, cx);
                });
            }
        })
        .detach();
    }
}
