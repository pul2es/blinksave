//! Why a run of yt-dlp failed. All of its wordings that matter are in this file.

use std::sync::LazyLock;

use regex::{Captures, Regex};
use serde::{Deserialize, Serialize};

use super::output::marked;
use super::shorten;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Problem {
    /// The site wants an account. Worth one try with Firefox.
    NeedsSignIn,
    /// Only some may see it, such as followers or adults. An account may be one of them.
    Restricted,
    /// The site has replaced the cookies since Firefox saved them.
    CookiesStale,
    FirefoxMissing,
    /// Firefox is there, but its cookies cannot be read.
    FirefoxBlocked,
    /// Signed in, but the account itself has to prove its age.
    AgeCheck,
    Private,
    Gone,
    Region,
    Unsupported,
    /// The page was read, and it holds none.
    NoVideo,
    Drm,
    RateLimited,
    Network,
    DiskFull,
    NoAccess,
    /// yt-dlp no longer understands the site. A newer one may.
    SiteChanged,
    /// Nothing arrives.
    Stuck,
    /// The message itself, without user folders and full addresses.
    Other(String),
}

/// What stood in the way when `classify` gives `Network`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Barrier {
    /// The connection itself, as far as one can tell.
    Line,
    /// The name of the site is not known, or no name can be looked up.
    Host,
    /// The server has answered, with an error of its own.
    Server,
    /// It has sent less than it had announced.
    Short,
    Certificate,
}

const BARRIERS: &[(Barrier, &[&str])] = &[
    (Barrier::Server, &["http error 5"]),
    (Barrier::Short, &["more expected", "content too short"]),
    (
        Barrier::Certificate,
        &["certificate_verify_failed", "[ssl:"],
    ),
    (
        Barrier::Host,
        &["getaddrinfo failed", "name resolution", "failed to resolve"],
    ),
];

/// ffmpeg writes these too, without the word "ERROR", so every line is searched.
const DISK_FULL: [&str; 4] = [
    "no space left",
    "not enough space on the disk",
    "[errno 28]",
    "[winerror 112]",
];

/// Searched in an error line, in lower case. The first hit counts, so the order matters: many
/// messages hold the words of a later rule as well.
const RULES: &[(Problem, &[&str])] = &[
    (
        Problem::FirefoxMissing,
        &["could not find firefox cookies database"],
    ),
    (
        Problem::FirefoxBlocked,
        &[
            "cookies.sqlite",
            "database is locked",
            "file is not a database",
        ],
    ),
    (
        Problem::RateLimited,
        &[
            "rate-limited",
            "http error 429",
            "too many requests",
            "content isn't available, try again later",
        ],
    ),
    (
        Problem::Region,
        &[
            "geo restriction",
            "geo-restrict",
            "geo restricted",
            "from your location",
            "in your country",
            "in your region",
            "ip address is blocked from accessing",
        ],
    ),
    (Problem::Drm, &["drm protect", "drm-protect"]),
    // Before the sign-in: YouTube adds the same advice, but an account rarely helps here.
    (Problem::Private, &["private video", "video is private"]),
    // Also before the sign-in, for the same reason.
    (
        Problem::Restricted,
        &[
            "available to everyone",
            "certain audiences",
            "who follow this account",
            "account that has access",
            "account that has been approved",
            "limits who can view",
            "not authorized to view",
            "have permission to view",
            "not available, facebook said",
        ],
    ),
    (
        Problem::NeedsSignIn,
        &[
            "--cookies-from-browser",
            "only available for registered users",
            "sign in to",
            "log in to",
            "log into",
            "requires authentication",
            "authentication is required",
            "fresh cookies",
            "content is unreachable",
            "login required",
            "members-only",
            "this channel's members",
            "http error 401",
        ],
    ),
    (
        Problem::Unsupported,
        &[
            "unsupported url",
            "is not a valid url",
            "website is no longer supported",
        ],
    ),
    (
        Problem::NoVideo,
        &[
            "there is no video in this post",
            "no video could be found in this tweet",
            "no media found",
        ],
    ),
    (Problem::Stuck, &["did not get any data blocks"]),
    (
        Problem::Network,
        &[
            "http error 5",
            "getaddrinfo failed",
            "name resolution",
            "failed to resolve",
            "timed out",
            "connection refused",
            "connection reset",
            "connection aborted",
            "remote end closed",
            "forcibly closed",
            "network is unreachable",
            "unable to connect to proxy",
            "more expected",
            "content too short",
            "certificate_verify_failed",
            "[ssl:",
            "[winerror 100",
            "transporterror",
        ],
    ),
    (
        Problem::NoAccess,
        &[
            "[errno 13]",
            "permission denied",
            "access is denied",
            "[winerror 5]",
            "[winerror 32]",
            "unable to open for writing",
        ],
    ),
    // Before `Gone`: here the page was there, and only the address made from it was refused.
    (
        Problem::SiteChanged,
        &["unable to download video data: http error 4"],
    ),
    (
        Problem::Gone,
        &[
            "has been removed",
            "no longer available",
            "video unavailable",
            "video is not available",
            "video isn't available",
            "has been deleted",
            "been terminated",
            "does not exist",
            "http error 404",
            "http error 410",
        ],
    ),
    (
        Problem::SiteChanged,
        &[
            "please report this issue",
            "no video formats found",
            "requested format is not available",
            "unable to extract",
            "http error 400",
            "http error 403",
            "downloaded file is empty",
        ],
    ),
];

/// yt-dlp tells why a piece did not come before the error itself. It can stand inside a line,
/// behind a lone carriage return.
const PIECE: &str = "not found, unable to continue";
const PIECE_CAUSE: &str = "[download] got error:";

/// Finds the cause in what yt-dlp wrote to its error pipe.
pub fn classify(stderr: &[String]) -> Problem {
    let plain: Vec<String> = stderr.iter().map(|line| simplify(line)).collect();
    let any = |words: &str| plain.iter().any(|line| line.contains(words));
    if DISK_FULL.iter().any(|words| any(words)) {
        return Problem::DiskFull;
    }

    // The last error is the one that ended the run.
    let errors = || plain.iter().rev().filter(|line| line.starts_with("error:"));
    if errors().next().is_some_and(|line| line.contains(PIECE)) {
        let mut causes = plain.iter().rev();
        let cause = causes.find(|line| line.contains(PIECE_CAUSE));
        let found = cause.and_then(|line| rule(line));
        return match found {
            // The page was there, only the address of the piece is no good any more.
            None | Some(Problem::Gone) => Problem::SiteChanged,
            Some(problem) => problem,
        };
    }
    let found = errors().find_map(|line| rule(line));

    // By then the site had given everything, so its warnings are not the reason.
    let after_download = errors()
        .next()
        .is_some_and(|line| line.starts_with("error: postprocessing:"));
    if after_download {
        return found.unwrap_or_else(|| Problem::Other(last_words(stderr)));
    }

    // The reason behind an error can stand in a warning above it.
    let vague = matches!(found, None | Some(Problem::SiteChanged));
    let account = vague
        || matches!(
            found,
            Some(Problem::NeedsSignIn | Problem::Restricted | Problem::Private)
        );
    if account && any("account cookies are no longer valid") {
        return Problem::CookiesStale;
    }
    if account && any("account age-verification") {
        return Problem::AgeCheck;
    }
    if vague && any("missing without authentication") {
        return Problem::NeedsSignIn;
    }
    found.unwrap_or_else(|| Problem::Other(last_words(stderr)))
}

pub(crate) fn barrier(stderr: &[String]) -> Barrier {
    let mut errors = stderr.iter().rev().map(|line| simplify(line));
    let last = errors.find(|line| rule(line) == Some(Problem::Network));
    let is_in = |words: &&str| last.as_ref().is_some_and(|line| line.contains(*words));
    let found = BARRIERS.iter().find(|(_, words)| words.iter().any(is_in));
    found.map_or(Barrier::Line, |(barrier, _)| *barrier)
}

fn rule(line: &str) -> Option<Problem> {
    RULES
        .iter()
        .find(|(_, words)| words.iter().any(|words| line.contains(words)))
        .map(|(problem, _)| problem.clone())
}

/// Sites write both kinds of apostrophe.
fn simplify(line: &str) -> String {
    line.trim().to_lowercase().replace('’', "'")
}

fn last_words(stderr: &[String]) -> String {
    let lines = || stderr.iter().rev().map(|line| line.trim());
    let error = lines().find_map(|line| line.strip_prefix("ERROR:"));
    let is_message =
        |line: &&str| !line.is_empty() && !line.starts_with("WARNING:") && marked(line).is_none();
    let last = || lines().find(is_message);
    let words = error.or_else(last).unwrap_or_default().trim();
    if words.is_empty() {
        return "yt-dlp ended unexpectedly".into();
    }
    shorten(scrub(words))
}

/// Makes a message fit to show and to store: user folders become `%USERPROFILE%`, and addresses
/// are cut to their host, since the rest can hold a signature or a password.
pub fn scrub(text: &str) -> String {
    static ADDRESS: LazyLock<Regex> =
        LazyLock::new(|| pattern(r#"[a-z][a-z0-9+.-]*://[^\s'"<>]*"#));
    // The tail of an address that is told without its host.
    static QUERY: LazyLock<Regex> = LazyLock::new(|| pattern(r#"\?[^\s'"<>=]*=[^\s'"<>]*"#));
    // Python doubles the backslashes when it quotes a path.
    static ANY_USER: LazyLock<Regex> =
        LazyLock::new(|| pattern(r#"[a-z]:[\\/]+users[\\/]+[^\\/:*?'"<>|]+"#));
    // This user's folder can lie elsewhere, or hold an apostrophe.
    static THIS_USER: LazyLock<Option<Regex>> = LazyLock::new(|| {
        let folder = std::env::var("USERPROFILE").ok()?;
        let steps: Vec<String> = folder
            .split(['\\', '/'])
            .filter(|step| !step.is_empty())
            .map(regex::escape)
            .collect();
        (steps.len() > 1).then(|| pattern(&format!(r"{}\b", steps.join(r"[\\/]+"))))
    });

    let text = ADDRESS.replace_all(text, |found: &Captures| host(&found[0]).to_owned());
    let text = QUERY.replace_all(&text, "");
    let text = match &*THIS_USER {
        Some(folder) => folder.replace_all(&text, "%USERPROFILE%"),
        None => text,
    };
    ANY_USER.replace_all(&text, "%USERPROFILE%").into_owned()
}

fn host(address: &str) -> &str {
    let rest = address.split_once("://").map_or("", |(_, rest)| rest);
    let host = rest.split(['/', '\\', '?', '#']).next().unwrap_or_default();
    host.rsplit_once('@').map_or(host, |(_, host)| host)
}

fn pattern(text: &str) -> Regex {
    Regex::new(&format!("(?i){text}")).expect("the patterns in this file are valid")
}
