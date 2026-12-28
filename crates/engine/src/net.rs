//! Fetching over HTTP. Every call blocks, so none belongs on the window's thread.

use std::error::Error;
use std::ffi::OsString;
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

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

#[derive(Debug)]
pub enum NetError {
    /// No answer, or the connection broke. `detail` is for a log.
    NoConnection {
        host: String,
        detail: String,
    },
    Status(u16),
    /// The server's answer makes no sense here.
    Unexpected(&'static str),
    Stopped,
    File(io::Error),
}

/// The reason only, to be put behind "Couldn't ...: ".
impl fmt::Display for NetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            NetError::NoConnection { host, .. } => write!(f, "no connection to {host}"),
            NetError::Status(code) => write!(f, "the server answered with error {code}"),
            NetError::Unexpected(what) => f.write_str(what),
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
        let answer = self.get(url, None, 0)?;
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
        let mut answer = good(self.get(url, None, 10)?)?;
        let body = answer.body_mut().with_config().limit(LONGEST_TEXT);
        body.read_to_string().map_err(|error| broken(url, error))
    }

    /// Downloads to `<to>.partial`, goes on with what is there from an earlier time, and gives the
    /// file its name when it is whole. `seen` gets the bytes so far and the size, if it is known.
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
            let may_pass = match error {
                NetError::NoConnection { .. } => true,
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
        let mut answer = self.get(url, (done > 0).then_some(done), 10)?;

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
                return Err(broken(url, "the part on disk does not fit"));
            }
            _ => {
                answer = good(answer)?;
                file.set_len(0).map_err(NetError::File)?;
                file.rewind().map_err(NetError::File)?;
                done = 0;
                header(&answer, CONTENT_LENGTH).and_then(|size| size.parse().ok())
            }
        };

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
                Err(error) => return Err(broken(url, error)),
            };
            file.write_all(&buffer[..read]).map_err(NetError::File)?;
            done += read as u64;
            seen(done, total);
        }
        if total.is_some_and(|total| done < total) {
            return Err(broken(url, "the answer ended early"));
        }
        file.sync_all().map_err(NetError::File)
    }

    fn get(
        &self,
        url: &str,
        from: Option<u64>,
        redirects: u32,
    ) -> Result<Response<Body>, NetError> {
        let mut request = self.agent.get(url);
        if let Some(from) = from {
            request = request.header(RANGE, format!("bytes={from}-"));
        }
        request
            .config()
            .max_redirects(redirects)
            // A secure address must not lead to an open one.
            .https_only(url.starts_with("https://"))
            .proxy(proxy_for(url))
            .build()
            .call()
            .map_err(|error| broken(url, error))
    }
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

fn broken(url: &str, detail: impl fmt::Display) -> NetError {
    NetError::NoConnection {
        host: host(url).unwrap_or_else(|| "the server".into()),
        detail: detail.to_string(),
    }
}

fn host(url: &str) -> Option<String> {
    Some(url.parse::<Uri>().ok()?.host()?.to_owned())
}

/// `HTTPS_PROXY` and its relatives, or else what the user set in Windows. It is read each time,
/// because it changes while the app runs. A setup script (PAC) is not understood.
fn proxy_for(url: &str) -> Option<Proxy> {
    let host = host(url)?;
    if host == "localhost" || host == "[::1]" || host.starts_with("127.") {
        return None;
    }
    Proxy::try_from_env().or_else(|| {
        let settings = windows_registry::CURRENT_USER
            .open(r"Software\Microsoft\Windows\CurrentVersion\Internet Settings")
            .ok()?;
        if settings.get_u32("ProxyEnable").ok()? == 0 {
            return None;
        }
        let except = settings.get_string("ProxyOverride").unwrap_or_default();
        windows_proxy(&settings.get_string("ProxyServer").ok()?, &except)
    })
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
