//! The small pictures beside the titles, kept as files.

use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::thread;
use std::time::SystemTime;

use image::codecs::jpeg::JpegEncoder;
use image::{ImageReader, Limits};
use sha2::{Digest, Sha256};

use crate::net::Net;
use crate::queue::JobId;

const LARGEST: u64 = 5 * 1024 * 1024;
const WIDTH: u32 = 320;
const QUALITY: u8 = 85;
const CACHE: u64 = 200 * 1024 * 1024;
/// The cache is looked through again after so many new pictures.
const LOOK_EVERY: usize = 200;
const THREADS: usize = 3;

struct Wish {
    job: JobId,
    url: String,
    path: PathBuf,
}

pub(crate) struct Thumbs {
    dir: PathBuf,
    wishes: mpsc::Sender<Wish>,
    stop: Arc<AtomicBool>,
}

impl Thumbs {
    /// `found` is told the file of a job's picture once it is there. Without a picture it is not
    /// called.
    pub fn open(
        dir: PathBuf,
        net: Arc<Net>,
        found: impl Fn(JobId, PathBuf) + Clone + Send + 'static,
    ) -> io::Result<Thumbs> {
        let (wishes, open) = mpsc::channel::<Wish>();
        let open = Arc::new(Mutex::new(open));
        let stop = Arc::new(AtomicBool::new(false));
        for number in 0..THREADS {
            let (dir, net, found) = (dir.clone(), net.clone(), found.clone());
            let (open, stop) = (open.clone(), stop.clone());
            let next = move || open.lock().unwrap_or_else(PoisonError::into_inner).recv();
            let work = move || {
                if number == 0 {
                    shrink(&dir);
                }
                let mut seen = 0;
                while let Ok(wish) = next() {
                    if stop.load(Ordering::Relaxed) {
                        return;
                    }
                    if is_picture(&wish.path) || make(&net, &wish, &stop).is_some() {
                        found(wish.job, wish.path);
                    }
                    seen += 1;
                    if seen % LOOK_EVERY == 0 {
                        shrink(&dir);
                    }
                }
            };
            thread::Builder::new().name("thumbs".into()).spawn(work)?;
        }
        Ok(Thumbs { dir, wishes, stop })
    }

    /// Where the picture of this video is, or will be.
    pub fn path(&self, page: &str, item: Option<u32>) -> PathBuf {
        let name = format!("{page}\n{}", item.unwrap_or(0));
        let hash = Sha256::digest(name.as_bytes());
        let hash: String = hash.iter().take(16).map(|b| format!("{b:02x}")).collect();
        self.dir.join(format!("{hash}.jpg"))
    }

    pub fn fetch(&self, job: JobId, url: String, path: PathBuf) {
        // Fails only if all threads are gone, and then there are no pictures.
        let _ = self.wishes.send(Wish { job, url, path });
    }

    pub fn close(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// A power loss can leave an empty file.
pub(crate) fn is_picture(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|about| about.is_file() && about.len() > 0)
}

fn make(net: &Net, wish: &Wish, closing: &AtomicBool) -> Option<()> {
    // Two jobs can want the same picture at the same time.
    let raw = wish.path.with_extension(format!("{}.raw", wish.job.0));
    let small = wish.path.with_extension(format!("{}.new", wish.job.0));
    let stop = AtomicBool::new(false);
    let seen = |done: u64, total: Option<u64>| {
        if total.unwrap_or(done).max(done) > LARGEST || closing.load(Ordering::Relaxed) {
            stop.store(true, Ordering::Relaxed);
        }
    };
    let fetched = net.file(&wish.url, &raw, seen, &stop).ok();
    let made = fetched
        .and_then(|()| scale(&raw, &small))
        .and_then(|()| fs::rename(&small, &wish.path).ok());
    for left in [&raw, &raw.with_extension("raw.partial"), &small] {
        let _ = fs::remove_file(left);
    }
    made
}

fn scale(from: &Path, to: &Path) -> Option<()> {
    let mut limits = Limits::default();
    limits.max_image_width = Some(10_000);
    limits.max_image_height = Some(10_000);
    limits.max_alloc = Some(256 * 1024 * 1024);
    let file = BufReader::new(File::open(from).ok()?);
    let mut reader = ImageReader::new(file).with_guessed_format().ok()?;
    reader.limits(limits);
    let picture = reader.decode().ok()?;
    let picture = if picture.width() > WIDTH {
        // The height follows the width.
        picture.thumbnail(WIDTH, u32::MAX)
    } else {
        picture
    };
    let mut writer = BufWriter::new(File::create(to).ok()?);
    JpegEncoder::new_with_quality(&mut writer, QUALITY)
        .encode_image(&picture.to_rgb8())
        .ok()?;
    writer.into_inner().ok().map(drop)
}

/// Deletes the oldest pictures when there are too many.
fn shrink(dir: &Path) {
    let entries = fs::read_dir(dir).into_iter().flatten().flatten();
    let mut files: Vec<(SystemTime, u64, PathBuf)> = entries
        .filter_map(|entry| {
            let about = entry.metadata().ok().filter(fs::Metadata::is_file)?;
            Some((about.modified().ok()?, about.len(), entry.path()))
        })
        .collect();
    let mut size: u64 = files.iter().map(|(_, size, _)| size).sum();
    if size <= CACHE {
        return;
    }
    files.sort();
    for (_, bytes, path) in files {
        // Some room, so that this is not needed again at once.
        if size <= CACHE / 10 * 9 {
            return;
        }
        if fs::remove_file(path).is_ok() {
            size -= bytes;
        }
    }
}
