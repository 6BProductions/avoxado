// SPDX-License-Identifier: AGPL-3.0-or-later
//! New-version checks.
//!
//! Nothing here runs until the user turns `updates.check` on. Once on, a
//! check asks GitHub which release is newest and compares its tag with this
//! build. The request carries nothing but itself: a fixed name, no version,
//! no identifier, and no answer ever leaves the machine.
//!
//! Automatic checks are quiet. A missing release, a rate limit or a dead
//! network all mean "nothing found". Only the manual "Check now" reports a
//! failure.

use std::io::Read;
use std::time::Duration;

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender};
use serde::Deserialize;
use tracing::debug;

/// The repository's page, behind the About block's Github button. The one
/// address every other address here is built from.
pub(crate) const REPO_URL: &str = "https://github.com/6BProductions/avoxado";

/// This build's version, as `Cargo.toml` states it.
const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// How long one check may take, end to end. It runs on its own thread, so
/// this only bounds how long a dead network can keep that thread busy.
const CHECK_TIMEOUT: Duration = Duration::from_secs(15);

/// How often an automatic check runs. Avoxado stays open for days, so once
/// per launch alone would leave a week-old release unreported.
const CHECK_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);

/// The largest answer worth reading. GitHub's release object is a few
/// kilobytes; its notes are capped well below this.
const MAX_ANSWER_BYTES: u64 = 256 * 1024;

/// A published release that is newer than this build.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Release {
    /// The version without its leading `v`, as shown to the user.
    pub version: String,
    /// The release's page, already checked to be this repository's own.
    pub url: String,
}

/// What one check found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// Nothing newer, or nothing published. Quiet by design.
    Nothing,
    /// A release newer than this build exists.
    Available(Release),
    /// The check could not run. An automatic one drops this; a manual one
    /// shows it.
    Failed(String),
}

/// `owner/name`, read off the repository's page.
fn repo_slug() -> &'static str {
    REPO_URL
        .strip_prefix("https://github.com/")
        .unwrap_or(REPO_URL)
}

/// The list of releases.
fn releases_url() -> String {
    format!("{REPO_URL}/releases")
}

/// GitHub's answer to "which release is newest", as an address to ask.
/// Asking without an account allows 60 requests an hour from one address; a
/// check makes one a day.
fn latest_api_url() -> String {
    format!(
        "https://api.github.com/repos/{}/releases/latest",
        repo_slug()
    )
}

/// `x`, `x.y` or `x.y.z` as three numbers, with or without a leading `v`.
/// `None` for anything else: a pre-release, a build suffix, a word. Those
/// are never announced.
fn version_numbers(version: &str) -> Option<[u64; 3]> {
    let bare = version.strip_prefix('v').unwrap_or(version);
    let mut numbers = [0u64; 3];
    for (slot, piece) in numbers.iter_mut().zip(bare.split('.')) {
        if piece.is_empty() || !piece.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        *slot = piece.parse().ok()?;
    }
    Some(numbers)
}

/// Whether `latest` is a newer release than `current`. Anything that does
/// not read as a plain version is never newer.
pub(crate) fn is_newer(latest: &str, current: &str) -> bool {
    match (version_numbers(latest), version_numbers(current)) {
        (Some(latest), Some(current)) => latest > current,
        _ => false,
    }
}

/// The fields a check reads from GitHub's release object. Everything else
/// in the answer is ignored.
#[derive(Deserialize)]
struct LatestRelease {
    tag_name: String,
    html_url: Option<String>,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
}

/// Read GitHub's answer. `None` when it is not a finished release with a
/// plain version for a tag: a draft, a pre-release, an error page.
pub(crate) fn parse_latest_release(body: &str) -> Option<Release> {
    let release: LatestRelease = serde_json::from_str(body).ok()?;
    if release.draft || release.prerelease {
        return None;
    }
    let version = release
        .tag_name
        .strip_prefix('v')
        .unwrap_or(&release.tag_name);
    version_numbers(version)?;
    Some(Release {
        version: version.to_owned(),
        url: release_page(release.html_url.as_deref()),
    })
}

/// Where "View release" goes: GitHub's own link when it is a release page
/// of this repository, and the fixed list otherwise.
///
/// The link arrives from the network and is handed straight to the system's
/// URL handler, so it is never taken on trust. The tag may use letters,
/// digits and `._-+` only, which leaves a shell nothing to act on.
fn release_page(from_answer: Option<&str>) -> String {
    let own = format!("{}/tag/", releases_url());
    match from_answer {
        Some(url) if url.strip_prefix(&own).is_some_and(is_plain_tag) => url.to_owned(),
        _ => releases_url(),
    }
}

/// Whether `tag` could be a version tag: not empty, and only the characters
/// a version is written with.
fn is_plain_tag(tag: &str) -> bool {
    !tag.is_empty()
        && tag
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-+".contains(&byte))
}

/// Ask GitHub which release is newest and whether it is newer than this
/// build.
pub(crate) fn check() -> Outcome {
    #[cfg(debug_assertions)]
    if let Some(release) = stand_in::release() {
        return Outcome::Available(release);
    }

    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(CHECK_TIMEOUT))
        // Every answer comes back as a response. A 404 is GitHub saying
        // "nothing is published", which is an answer and not a failure.
        .http_status_as_error(false)
        .build()
        .into();
    let mut response = match agent
        .get(&latest_api_url())
        // GitHub asks clients to say who they are. The name alone is all it
        // gets: no version, nothing to tell one install from another.
        .header("User-Agent", "avoxado")
        .header("Accept", "application/vnd.github+json")
        .call()
    {
        Ok(response) => response,
        Err(error) => return Outcome::Failed(first_line(&error.to_string())),
    };
    match response.status().as_u16() {
        // No release yet, or a repository that is not public.
        404 => return Outcome::Nothing,
        200 => {}
        status => return Outcome::Failed(format!("GitHub answered {status}")),
    }
    let mut body = String::new();
    let read = response
        .body_mut()
        .as_reader()
        .take(MAX_ANSWER_BYTES)
        .read_to_string(&mut body);
    if let Err(error) = read {
        return Outcome::Failed(first_line(&format!(
            "the answer could not be read: {error}"
        )));
    }
    match parse_latest_release(&body) {
        Some(release) if is_newer(&release.version, CURRENT_VERSION) => Outcome::Available(release),
        // A published release that is not newer is good news, not an error.
        Some(_) => Outcome::Nothing,
        None => Outcome::Failed("the answer was not a release".to_owned()),
    }
}

/// The start of a message, without the pages a library can append. The
/// reason is only ever a tooltip and a log line.
fn first_line(message: &str) -> String {
    message
        .lines()
        .next()
        .unwrap_or_default()
        .chars()
        .take(200)
        .collect()
}

/// A running check thread: one handle to wake it, one to hear from it. The
/// thread lives exactly as long as the handle.
pub(crate) struct Checker {
    requests: Sender<Request>,
    results: Receiver<Outcome>,
}

/// What the sheet asks the check thread to do.
#[derive(Debug, Clone, Copy)]
enum Request {
    /// Check now instead of waiting for the next interval.
    CheckNow,
}

impl Checker {
    /// Start checking at once, then every [`CHECK_INTERVAL`], until this
    /// handle is dropped.
    pub(crate) fn spawn() -> Self {
        let (requests, request_rx) = crossbeam_channel::bounded::<Request>(1);
        let (result_tx, results) = crossbeam_channel::bounded::<Outcome>(4);
        // A thread that fails to start leaves checks off for this run.
        // Nothing else depends on it.
        let _ = std::thread::Builder::new()
            .name("avoxado-update-check".to_owned())
            .spawn(move || run(&request_rx, &result_tx));
        Self { requests, results }
    }

    /// Ask for a check now. It queues behind one already running.
    pub(crate) fn check_now(&self) {
        let _ = self.requests.try_send(Request::CheckNow);
    }

    /// The next finished check, if any.
    pub(crate) fn next_outcome(&self) -> Option<Outcome> {
        self.results.try_recv().ok()
    }
}

/// The check thread: check, wait, repeat. It ends when the sheet drops its
/// handle, so nothing outlives the app.
fn run(requests: &Receiver<Request>, results: &Sender<Outcome>) {
    loop {
        let outcome = check();
        debug!(outcome = ?outcome, "update check");
        // A closed or full result channel means nobody is listening. The
        // answer is dropped; the next wait ends the thread.
        let _ = results.try_send(outcome);
        match requests.recv_timeout(CHECK_INTERVAL) {
            Ok(Request::CheckNow) => {}
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

/// Debug builds only: `AVOXADO_DEBUG_UPDATE` names a version to report as
/// available, so the banner and the pop-up can be checked before any
/// release exists.
#[cfg(debug_assertions)]
mod stand_in {
    use std::sync::LazyLock;

    use super::{CURRENT_VERSION, Release, is_newer, releases_url, version_numbers};

    static VERSION: LazyLock<Option<String>> = LazyLock::new(|| {
        std::env::var("AVOXADO_DEBUG_UPDATE")
            .ok()
            .filter(|version| version_numbers(version).is_some())
    });

    pub(super) fn release() -> Option<Release> {
        let version = VERSION.as_deref()?;
        let bare = version.strip_prefix('v').unwrap_or(version);
        // The same rule as a real answer, so a stand-in that names the
        // running version or an older one reports nothing.
        is_newer(bare, CURRENT_VERSION).then(|| Release {
            version: bare.to_owned(),
            url: releases_url(),
        })
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    /// GitHub's answer for version 0.6.0. `html_url` is a JSON value (a
    /// quoted address, or `null`) and `extra` any further fields.
    fn answer(html_url: &str, extra: &str) -> String {
        format!(r#"{{ "tag_name": "v0.6.0", "html_url": {html_url}{extra} }}"#)
    }

    const OWN_PAGE: &str = "https://github.com/6BProductions/avoxado/releases/tag/v0.6.0";

    #[test]
    fn only_a_plain_newer_version_is_newer() {
        assert!(is_newer("0.6.0", "0.5.59"));
        assert!(is_newer("v0.6.0", "0.5.59"));
        assert!(is_newer("1.0", "0.9.9"));
        // Numbers compare as numbers: ten comes after nine.
        assert!(is_newer("0.10.0", "0.9.9"));
        assert!(!is_newer("0.9.9", "0.10.0"));

        assert!(!is_newer("0.5.59", "0.5.59"));
        assert!(!is_newer("0.5.58", "0.5.59"));
    }

    #[test]
    fn anything_that_is_not_a_plain_version_is_never_newer() {
        // A pre-release, a build suffix, a word, and nothing at all.
        for tag in ["0.6.0-rc.1", "0.6.0+build", "nightly", "", "v"] {
            assert!(!is_newer(tag, "0.5.59"), "{tag:?}");
        }
        assert!(!is_newer("0.6.0", "nightly"));
    }

    #[test]
    fn a_finished_release_is_read_with_its_own_page() {
        let body = format!(
            r#"{{ "tag_name": "v0.6.0", "name": "Avoxado 0.6.0",
                "html_url": "{OWN_PAGE}", "draft": false, "prerelease": false,
                "body": "Notes" }}"#
        );
        assert_eq!(
            parse_latest_release(&body),
            Some(Release {
                version: "0.6.0".to_owned(),
                url: OWN_PAGE.to_owned(),
            })
        );
    }

    #[test]
    fn drafts_prereleases_and_non_versions_are_not_released() {
        let page = format!("\"{OWN_PAGE}\"");
        assert!(
            parse_latest_release(&answer(&page, "")).is_some(),
            "both flags default to false"
        );
        assert!(parse_latest_release(&answer(&page, r#", "draft": true"#)).is_none());
        assert!(parse_latest_release(&answer(&page, r#", "prerelease": true"#)).is_none());
        assert!(parse_latest_release(r#"{ "tag_name": "nightly" }"#).is_none());
        assert!(parse_latest_release("{}").is_none(), "no tag at all");
        assert!(parse_latest_release("<html>Not found</html>").is_none());
    }

    #[test]
    fn only_the_projects_own_release_pages_are_trusted() {
        let trusted = parse_latest_release(&answer(&format!("\"{OWN_PAGE}\""), ""))
            .unwrap()
            .url;
        assert_eq!(trusted, OWN_PAGE);

        // Another host, another scheme, a shell metacharacter, an empty tag,
        // and no link at all all fall back to the fixed list.
        for html_url in [
            "\"https://example.com/6BProductions/avoxado/releases/tag/v0.6.0\"".to_owned(),
            "\"http://github.com/6BProductions/avoxado/releases/tag/v0.6.0\"".to_owned(),
            format!("\"{}/tag/v0.6.0&calc\"", releases_url()),
            format!("\"{}/tag/\"", releases_url()),
            "null".to_owned(),
        ] {
            let url = parse_latest_release(&answer(&html_url, "")).unwrap().url;
            assert_eq!(url, releases_url(), "{html_url}");
        }
    }

    #[test]
    fn every_address_comes_from_the_repository_page() {
        assert_eq!(repo_slug(), "6BProductions/avoxado");
        assert_eq!(releases_url(), format!("{REPO_URL}/releases"));
        assert_eq!(
            latest_api_url(),
            "https://api.github.com/repos/6BProductions/avoxado/releases/latest"
        );
    }
}
