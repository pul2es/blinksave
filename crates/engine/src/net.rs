//! Fetching over HTTP. Every call blocks, so none belongs on the window's thread.

use std::error::Error;
use std::ffi::OsString;
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use ureq::http::header::{CONTENT_LENGTH, CONTENT_RANGE, LOCATION, RANGE};
use ureq::http::{Response, StatusCode, Uri};
use ureq::tls::{RootCerts, TlsConfig};
use ureq::{Agent, Body, Proxy, ProxyProtocol};

use crate::store::while_held;

const CONNECT: Duration = Duration::from_secs(15);
/// A server that says nothing for this long is taken for gone.
const SILENCE: Duration = Duration::from_secs(30);
/// Attempts of one download that bring nothing new before it is given up.
const FRUITLESS: u32 = 3;
const BETWEEN: Duration = Duration::from_secs(1);
/// How long an antivirus may hold a file that has just arrived.
const HELD: Duration = Duration::from_secs(15);
const LONGEST_TEXT: u64 = 4 * 1024 * 1024;
/// Nothing the app fetches comes near it. It keeps a mistaken server from filling the disk.
const LARGEST_FILE: u64 = 500 * 1024 * 1024;
/// For a short text as a whole, from the first question to the last word.
const TEXT: Duration = Duration::from_secs(60);
const REDIRECTS: u32 = 10;

#[derive(Debug)]
pub enum NetError {
    /// No answer, or the connection broke. `detail` is for a log.
    NoConnection {
        host: String,
        detail: String,
    },
    /// The server could not prove who it is.
    Insecure {
        detail: String,
    },
    Proxy {
        host: String,
        wants_password: bool,
    },
    Status(u16),
    /// The server's answer makes no sense here.
    Unexpected(&'static str),
    TooLarge,
    Stopped,
    File(io::Error),
}

/// The reason only, to be put behind "Couldn't ...: ".
impl fmt::Display for NetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            NetError::NoConnection { host, .. } => write!(f, "no connection to {host}"),
            NetError::Insecure { .. } => {
                f.write_str("the secure connection was refused; check the date and time")
            }
            NetError::Proxy {
                host,
                wants_password: true,
            } => write!(f, "the proxy {host} asks for a password"),
            NetError::Proxy { host, .. } => write!(f, "no connection through the proxy {host}"),
            NetError::Status(code) => write!(f, "the server answered with error {code}"),
            NetError::Unexpected(what) => f.write_str(what),
            NetError::TooLarge => f.write_str("the file is larger than it can be"),
            NetError::Stopped => f.write_str("it was stopped"),
            NetError::File(error) => f.write_str(&file_reason(error)),
        }
    }
}

impl Error for NetError {}

/// Short words for what went wrong with a file on this computer.
pub(crate) fn file_reason(error: &io::Error) -> String {
    match error.kind() {
        io::ErrorKind::StorageFull => "the disk is full".into(),
        io::ErrorKind::PermissionDenied => "Windows does not let the file be written".into(),
        _ if crate::store::is_held(error) => "another program holds the file".into(),
        _ => error.to_string(),
    }
}

pub struct Net {
    agent: Agent,
}

impl Default for Net {
    fn default() -> Net {
        Net::new()
    }
}

impl Net {
    pub fn new() -> Net {
        let agent = Agent::config_builder()
            .user_agent(concat!("blinksave/", env!("CARGO_PKG_VERSION")))
            // The certificates of Windows, since an antivirus or a company may add its own.
            .tls_config(
                TlsConfig::builder()
                    .root_certs(RootCerts::PlatformVerifier)
                    .build(),
            )
            .http_status_as_error(false)
            .timeout_resolve(Some(CONNECT))
            .timeout_connect(Some(CONNECT))
            .timeout_recv_response(Some(SILENCE))
            .timeout_per_read(Some(SILENCE))
            .build()
            .into();
        Net { agent }
    }

    /// The address the server sends us on to, without going there.
    pub fn redirect(&self, url: &str) -> Result<String, NetError> {
        let (answer, _) = self.get_one(url, None, None, false)?;
        if !answer.status().is_redirection() {
            good(answer)?;
            return Err(NetError::Unexpected("the server did not name a release"));
        }
        let location = answer.headers().get(LOCATION);
        location
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned)
            .ok_or(NetError::Unexpected("the server did not name a release"))
    }

    pub fn text(&self, url: &str) -> Result<String, NetError> {
        let (answer, host) = self.get(url, None, Some(TEXT))?;
        let mut answer = good(answer)?;
        let body = answer.body_mut().with_config().limit(LONGEST_TEXT);
        body.read_to_string().map_err(|error| broken(&host, error))
    }

    /// How long a file is, if the server tells.
    pub fn size(&self, url: &str) -> Option<u64> {
        let (answer, _) = self.follow(url, None, Some(TEXT), true).ok()?;
        header(&good(answer).ok()?, CONTENT_LENGTH)?.parse().ok()
    }

    /// Downloads to `<to>.partial`, goes on with what is there from an earlier time, and gives the
    /// file its name when it is whole. Nothing over 500 MB is taken. `seen` gets the bytes so far and the size, if it is known.
    /// Whether it is the right file has to be checked afterwards.
    pub fn file(
        &self,
        url: &str,
        to: &Path,
        mut seen: impl FnMut(u64, Option<u64>),
        stop: &AtomicBool,
    ) -> Result<(), NetError> {
        if let Some(folder) = to.parent() {
            fs::create_dir_all(folder).map_err(NetError::File)?;
        }
        let mut partial = OsString::from(to);
        partial.push(".partial");
        let partial = Path::new(&partial);
        let size = || fs::metadata(partial).map_or(0, |file| file.len());

        // A long download is often cut. As long as each attempt brings something, it goes on.
        let mut most = size();
        let mut fruitless = 0;
        while let Err(error) = self.rest_of_file(url, partial, &mut seen, stop) {
            if let NetError::TooLarge = error {
                let _ = fs::remove_file(partial);
            }
            let may_pass = match error {
                NetError::NoConnection { .. } => true,
                NetError::Proxy { wants_password, .. } => !wants_password,
                NetError::Status(code) => code >= 500,
                _ => false,
            };
            if size() > most {
                most = size();
                fruitless = 0;
            } else {
                fruitless += 1;
            }
            if !may_pass || fruitless >= FRUITLESS {
                return Err(error);
            }
            thread::sleep(BETWEEN);
        }
        while_held(HELD, || fs::rename(partial, to)).map_err(NetError::File)
    }

    fn rest_of_file(
        &self,
        url: &str,
        partial: &Path,
        seen: &mut impl FnMut(u64, Option<u64>),
        stop: &AtomicBool,
    ) -> Result<(), NetError> {
        if stop.load(Ordering::Relaxed) {
            return Err(NetError::Stopped);
        }
        let mut options = OpenOptions::new();
        // Not opened for appending: Windows would not let it be emptied then.
        options.create(true).write(true).truncate(false);
        let mut file = while_held(HELD, || options.open(partial)).map_err(NetError::File)?;
        let mut done = file.seek(SeekFrom::End(0)).map_err(NetError::File)?;
        let (mut answer, host) = self.get(url, (done > 0).then_some(done), None)?;

        let range = header(&answer, CONTENT_RANGE);
        let total = match answer.status() {
            StatusCode::PARTIAL_CONTENT => {
                let range = range.unwrap_or_default();
                if !range.starts_with(&format!("bytes {done}-")) {
                    return Err(NetError::Unexpected("the server sent the wrong part"));
                }
                size_in(&range)
            }
            StatusCode::RANGE_NOT_SATISFIABLE if done > 0 => {
                if range.as_deref().and_then(size_in) == Some(done) {
                    return Ok(());
                }
                // Not a part of this file at all. The next attempt begins anew.
                file.set_len(0).map_err(NetError::File)?;
                return Err(broken(&host, "the part on disk does not fit"));
            }
            _ => {
                answer = good(answer)?;
                file.set_len(0).map_err(NetError::File)?;
                file.rewind().map_err(NetError::File)?;
                done = 0;
                header(&answer, CONTENT_LENGTH).and_then(|size| size.parse().ok())
            }
        };

        if total.is_some_and(|total| total > LARGEST_FILE) {
            return Err(NetError::TooLarge);
        }
        seen(done, total);
        let mut body = answer.body_mut().as_reader();
        let mut buffer = vec![0; 128 * 1024];
        loop {
            if stop.load(Ordering::Relaxed) {
                return Err(NetError::Stopped);
            }
            let read = match body.read(&mut buffer) {
                Ok(0) => break,
                Ok(read) => read,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(broken(&host, error)),
            };
            done += read as u64;
            if done > LARGEST_FILE {
                return Err(NetError::TooLarge);
            }
            file.write_all(&buffer[..read]).map_err(NetError::File)?;
            seen(done, total);
        }
        if total.is_some_and(|total| done < total) {
            return Err(broken(&host, "the answer ended early"));
        }
        file.sync_all().map_err(NetError::File)
    }

    fn get(
        &self,
        url: &str,
        from: Option<u64>,
        whole: Option<Duration>,
    ) -> Result<(Response<Body>, String), NetError> {
        self.follow(url, from, whole, false)
    }

    /// Follows redirects here and not in `ureq`, so that an error names the host that failed.
    /// Returns that of the answer, too.
    fn follow(
        &self,
        url: &str,
        from: Option<u64>,
        whole: Option<Duration>,
        head: bool,
    ) -> Result<(Response<Body>, String), NetError> {
        let started = Instant::now();
        let mut url = url.to_owned();
        for _ in 0..REDIRECTS {
            let left = whole.map(|whole| whole.saturating_sub(started.elapsed()));
            let (answer, host) = self.get_one(&url, from, left, head)?;
            let next = header(&answer, LOCATION).filter(|_| answer.status().is_redirection());
            let Some(next) = next else {
                return Ok((answer, host));
            };
            let next = onward(&url, next);
            if url.starts_with("https://") && !next.starts_with("https://") {
                let what = "the server leads to an address that is not secure";
                return Err(NetError::Unexpected(what));
            }
            url = next;
        }
        Err(NetError::Unexpected("the server leads in a circle"))
    }

    /// `whole` limits the time until the last byte of the answer. With `head` only the head of the
    /// answer is asked for.
    fn get_one(
        &self,
        url: &str,
        from: Option<u64>,
        whole: Option<Duration>,
        head: bool,
    ) -> Result<(Response<Body>, String), NetError> {
        let host = host(url).ok_or(NetError::Unexpected("the address makes no sense"))?;
        let proxy = proxy_for(url, &host);
        let mut request = if head {
            self.agent.head(url)
        } else {
            self.agent.get(url)
        };
        if let Some(from) = from {
            request = request.header(RANGE, format!("bytes={from}-"));
        }
        let answer = request
            .config()
            .max_redirects(0)
            .timeout_global(whole)
            .proxy(proxy.clone())
            .build()
            .call();
        match answer {
            Ok(answer) => Ok((answer, host)),
            Err(error) => Err(refused(&host, proxy.as_ref(), &error)),
        }
    }
}

/// The address a redirect names. Without a host it belongs to the same server.
fn onward(url: &str, location: String) -> String {
    let server = url
        .split_once("://")
        .and_then(|(scheme, rest)| Some((scheme, rest.split('/').next()?)));
    match server {
        Some((scheme, _)) if location.starts_with("//") => format!("{scheme}:{location}"),
        Some((scheme, host)) if location.starts_with('/') => format!("{scheme}://{host}{location}"),
        _ => location,
    }
}

/// Why no answer came.
fn refused(host: &str, proxy: Option<&Proxy>, error: &ureq::Error) -> NetError {
    if let ureq::Error::Io(io) = error
        && io.kind() == io::ErrorKind::InvalidData
        && io.to_string().contains("certificate")
    {
        return NetError::Insecure {
            detail: format!("{host}: {io}"),
        };
    }
    let through = |wants_password| {
        proxy.map(|proxy| NetError::Proxy {
            host: proxy.host().into(),
            wants_password,
        })
    };
    let by_proxy = match error {
        ureq::Error::ConnectProxyFailed(reason) => through(reason.contains("407")),
        // The site itself is behind the proxy, so it was the proxy that was not there.
        ureq::Error::Io(io) if io.kind() == io::ErrorKind::ConnectionRefused => through(false),
        _ => None,
    };
    by_proxy.unwrap_or_else(|| broken(host, error))
}

fn good(answer: Response<Body>) -> Result<Response<Body>, NetError> {
    if answer.status().is_success() {
        Ok(answer)
    } else {
        Err(NetError::Status(answer.status().as_u16()))
    }
}

fn header(answer: &Response<Body>, name: ureq::http::HeaderName) -> Option<String> {
    Some(answer.headers().get(name)?.to_str().ok()?.to_owned())
}

/// The size of the whole file in "bytes 5-9/10" and "bytes */10".
fn size_in(range: &str) -> Option<u64> {
    range.rsplit_once('/')?.1.parse().ok()
}

fn broken(host: &str, detail: impl fmt::Display) -> NetError {
    NetError::NoConnection {
        host: host.into(),
        detail: detail.to_string(),
    }
}

fn host(url: &str) -> Option<String> {
    Some(url.parse::<Uri>().ok()?.host()?.to_owned())
}

/// `HTTPS_PROXY` and its relatives, or else what the user set in Windows. It is read each time,
/// because it changes while the app runs. A setup script (PAC) is not understood.
fn proxy_for(url: &str, host: &str) -> Option<Proxy> {
    if host == "localhost" || host == "[::1]" || host.starts_with("127.") {
        return None;
    }
    let from_windows = || {
        let settings = windows_registry::CURRENT_USER
            .open(r"Software\Microsoft\Windows\CurrentVersion\Internet Settings")
            .ok()?;
        if settings.get_u32("ProxyEnable").ok()? == 0 {
            return None;
        }
        let except = settings.get_string("ProxyOverride").unwrap_or_default();
        windows_proxy(&settings.get_string("ProxyServer").ok()?, &except)
    };
    let uri: Uri = url.parse().ok()?;
    Proxy::try_from_env()
        .or_else(from_windows)
        .filter(|proxy| !proxy.is_no_proxy(&uri))
}

/// `servers` is "host:port", or "http=host:port;https=host:port" with one for each kind.
fn windows_proxy(servers: &str, except: &str) -> Option<Proxy> {
    let server = if servers.contains('=') {
        let named = |kind: &str| {
            let mut pairs = servers.split(';').filter_map(|pair| pair.split_once('='));
            pairs
                .find_map(|(name, server)| name.trim().eq_ignore_ascii_case(kind).then_some(server))
        };
        named("https").or_else(|| named("http"))?
    } else {
        servers
    };
    let server = server.trim();
    let server = server.strip_prefix("http://").unwrap_or(server);
    let (host, port) = server.trim_end_matches('/').rsplit_once(':')?;
    let mut proxy = Proxy::builder(ProxyProtocol::Http)
        .host(host)
        .port(port.parse().ok()?);
    for name in except.split(';').map(str::trim) {
        // "<local>" stands for names without a dot, which are never asked for here.
        if !name.is_empty() && name != "<local>" {
            proxy = proxy.no_proxy(name);
        }
    }
    proxy.build().ok()
}
