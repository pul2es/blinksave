//! The engine of Blinksave: it downloads, keeps the queue and updates the tools. It draws nothing.

pub mod api;
pub mod app_update;
pub mod engine;
mod files;
pub mod firefox;
pub mod history;
pub mod net;
pub mod paths;
pub mod place;
mod post;
pub mod process;
pub mod queue;
pub mod runner;
pub mod settings;
pub mod store;
mod thumbs;
pub mod tools;
pub mod ytdlp;
