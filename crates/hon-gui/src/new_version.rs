//! hon-gui replacing itself with a newer release from GitHub.
//!
//! Only release builds do this (the `self-update` feature): a hon-gui from a package manager
//! or built from source is updated the way it was installed. A release build somewhere it
//! can't write, as `/usr/bin` or a disk image, links to the release instead.
//!
//! An update is downloaded, checked against the SHA-256 GitHub lists for it, unpacked next to
//! the hon in use, and run once with `--version`. Only then does it take the old one's place,
//! so an update that can't run here leaves hon as it was. The new version starts with the
//! next restart.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use anyhow::{Context, bail, ensure};
use futures::StreamExt;
use futures::channel::mpsc;
use hon_core::sources::{http_client, http_client_builder};
use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::task::{Task, window};

pub const ENABLED: bool = cfg!(feature = "self-update");
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Set when building to try an update out against a server of your own.
const LATEST: &str = match option_env!("HON_LATEST_RELEASE_URL") {
    Some(url) => url,
    None => "https://api.github.com/repos/OseSem/hon/releases/latest",
};
/// How long a download may go without a byte.
const STALLED: Duration = Duration::from_secs(30);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(30 * 60);
/// How long the new version may take to say its version. macOS scans a new program first.
const TRY_TIMEOUT: Duration = Duration::from_secs(60);

/// A release newer than this hon.
#[derive(Debug, Clone, PartialEq)]
pub struct Release {
    pub version: String,
    /// Its page on GitHub, with what changed.
    pub page: String,
    /// `None` when hon can't replace itself, so the page is where to get it.
    pub download: Option<Download>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Download {
    url: String,
    size: u64,
    sha256: String,
}

impl Release {
    /// A made-up release, for tests; `here` when hon could install it.
    #[cfg(test)]
    pub fn fake(version: &str, here: bool) -> Release {
        Release {
            version: version.to_string(),
            page: "https://example.com/release".to_string(),
            download: here.then(|| Download {
                url: "https://example.com/hon".to_string(),
                size: 20,
                sha256: "abc".to_string(),
            }),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub enum State {
    /// Not looked for one yet, or looking on its own failed.
    #[default]
    Unknown,
    Checking,
    Newest,
    Failed(String),
    Available(Release),
    /// This many percent downloaded.
    Installing(Release, u8),
    /// In place at this path, and started by a restart.
    Installed(Release, PathBuf),
}

#[derive(Debug, Clone)]
pub enum Msg {
    Check,
    /// `asked` when the user did: starting hon says nothing when it can't look.
    Checked {
        asked: bool,
        found: Result<Option<Release>, String>,
    },
    Install,
    Progress(u8),
    Installed(Result<PathBuf, String>),
    /// Opens the release's page in the browser.
    Page,
    Restart,
}

impl State {
    /// `waits_for` says why hon can't restart yet, if it can't.
    pub fn update(
        &mut self,
        msg: Msg,
        waits_for: Option<String>,
        notes: &mut Vec<String>,
    ) -> Task<Msg> {
        match msg {
            Msg::Check => {
                if matches!(self, State::Installing(..) | State::Installed(..)) {
                    return Task::none();
                }
                *self = State::Checking;
                check(true)
            }
            Msg::Checked { asked, found } => {
                if matches!(self, State::Installing(..) | State::Installed(..)) {
                    return Task::none();
                }
                match found {
                    Ok(Some(release)) => *self = State::Available(release),
                    Ok(None) => *self = State::Newest,
                    Err(e) if asked => *self = State::Failed(e),
                    Err(_) => {}
                }
                Task::none()
            }
            Msg::Install => {
                let State::Available(release) = self else {
                    return Task::none();
                };
                let Some(download) = release.download.clone() else {
                    let _ = open::that_detached(&release.page);
                    return Task::none();
                };
                let release = release.clone();
                let version = release.version.clone();
                *self = State::Installing(release, 0);
                let (tx, rx) = mpsc::unbounded();
                let install = async move {
                    let progress = |percent| {
                        let _ = tx.unbounded_send(percent);
                    };
                    let installed = install(&download, &version, progress).await;
                    Msg::Installed(installed.map_err(|e| format!("{e:#}")))
                };
                let install = futures::stream::once(install);
                let events = futures::stream::select(rx.map(Msg::Progress), install);
                Task::run(events, |msg| msg)
            }
            Msg::Progress(percent) => {
                if let State::Installing(_, p) = self {
                    *p = percent;
                }
                Task::none()
            }
            Msg::Installed(result) => {
                let State::Installing(release, _) = self else {
                    return Task::none();
                };
                let release = release.clone();
                *self = match result {
                    Ok(path) => State::Installed(release, path),
                    Err(e) => {
                        let why = format!("Couldn't update hon to {}: {e}", release.version);
                        eprintln!("warning: {why}");
                        notes.push(why);
                        State::Available(release)
                    }
                };
                Task::none()
            }
            Msg::Page => {
                if let State::Available(r) | State::Installing(r, _) | State::Installed(r, _) = self
                {
                    let _ = open::that_detached(&r.page);
                }
                Task::none()
            }
            Msg::Restart => {
                let State::Installed(_, path) = self else {
                    return Task::none();
                };
                if let Some(why) = waits_for {
                    notes.push(why);
                    return Task::none();
                }
                let path = path.clone();
                window::run(move |_, cx| {
                    // Named, since on Linux the running program's path is gone by now.
                    cx.set_restart_path(path);
                    cx.restart();
                })
            }
        }
    }
}

/// Asks GitHub for the newest release.
pub fn check(asked: bool) -> Task<Msg> {
    Task::perform(newest(LATEST), move |found| Msg::Checked {
        asked,
        found: found.map_err(|e| format!("{e:#}")),
    })
}

/// Removes the version an update replaced, which Windows can't delete while it runs.
pub fn sweep() {
    if ENABLED
        && cfg!(windows)
        && let Ok(target) = installed()
    {
        let _ = fs::remove_file(replaced(&target));
    }
}

#[derive(Deserialize)]
struct Latest {
    tag_name: String,
    html_url: String,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    size: u64,
    browser_download_url: String,
    digest: Option<String>,
}

async fn newest(url: &str) -> anyhow::Result<Option<Release>> {
    let latest = http_client()
        .get(url)
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .map_err(unreachable)?
        .json()
        .await
        .map_err(unreachable)?;
    let replaceable = installed().and_then(|t| staging(&t)).is_ok();
    Ok(newer(latest, VERSION, replaceable))
}

/// What went wrong in a few words: reqwest's own say the same thing three times over.
fn unreachable(e: reqwest::Error) -> anyhow::Error {
    if let Some(status) = e.status() {
        return anyhow::anyhow!("GitHub answered {status}");
    }
    anyhow::anyhow!(if e.is_timeout() {
        "GitHub took too long to answer"
    } else if e.is_connect() {
        "can't reach GitHub"
    } else {
        "the connection broke off"
    })
}

fn newer(latest: Latest, current: &str, replaceable: bool) -> Option<Release> {
    let version = latest.tag_name.trim_start_matches('v');
    if parse(version)? <= parse(current)? {
        return None;
    }
    let wanted = archive_name();
    let download = latest
        .assets
        .into_iter()
        .filter(|_| replaceable)
        .find(|a| a.name == wanted)
        .and_then(|a| {
            Some(Download {
                url: a.browser_download_url,
                size: a.size,
                sha256: a.digest?.strip_prefix("sha256:")?.to_string(),
            })
        });
    Some(Release {
        version: version.to_string(),
        page: latest.html_url,
        download,
    })
}

/// `1.2.3`; anything else, as a prerelease, isn't offered.
fn parse(version: &str) -> Option<[u64; 3]> {
    let parts: Option<Vec<u64>> = version.split('.').map(|p| p.parse().ok()).collect();
    parts?.try_into().ok()
}

/// This platform's archive in a release.
fn archive_name() -> String {
    let arch = std::env::consts::ARCH;
    if cfg!(target_os = "macos") {
        "hon-gui-macos.zip".to_string()
    } else if cfg!(windows) {
        format!("hon-gui-{arch}-pc-windows-msvc.zip")
    } else {
        format!("hon-gui-{arch}-unknown-linux-gnu.tar.xz")
    }
}

/// What an update replaces: `hon.app` on macOS, the program elsewhere.
fn installed() -> anyhow::Result<PathBuf> {
    let exe = std::env::current_exe()?;
    if cfg!(windows) {
        return Ok(exe);
    }
    // Homebrew links `hon-gui` to the program inside hon.app.
    let exe = exe.canonicalize()?;
    if cfg!(target_os = "macos") {
        return bundle(&exe);
    }
    Ok(exe)
}

fn bundle(exe: &Path) -> anyhow::Result<PathBuf> {
    exe.ancestors()
        .nth(3)
        .filter(|p| p.extension().is_some_and(|e| e == "app"))
        .map(Path::to_path_buf)
        .context("hon isn't running from hon.app")
}

/// A folder beside `target`, so moving out of it is a rename. Goes when it's dropped.
fn staging(target: &Path) -> anyhow::Result<tempfile::TempDir> {
    let dir = target.parent().context("hon has no folder")?;
    tempfile::Builder::new()
        .prefix(".hon-update-")
        .tempdir_in(dir)
        .with_context(|| format!("can't write to {}", dir.display()))
}

async fn install(
    download: &Download,
    version: &str,
    progress: impl Fn(u8),
) -> anyhow::Result<PathBuf> {
    let target = installed()?;
    let archive = fetch(download, progress).await?;
    replace(target, archive, version.to_string()).await
}

async fn fetch(download: &Download, progress: impl Fn(u8)) -> anyhow::Result<Vec<u8>> {
    let client = http_client_builder()
        .timeout(DOWNLOAD_TIMEOUT)
        .read_timeout(STALLED)
        .build()?;
    let mut response = client
        .get(&download.url)
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .map_err(unreachable)?;
    let mut bytes = Vec::new();
    let mut hash = Sha256::new();
    let mut last = 0;
    while let Some(chunk) = response.chunk().await.map_err(unreachable)? {
        hash.update(&chunk);
        bytes.extend_from_slice(&chunk);
        let got = bytes.len() as u64;
        ensure!(got <= download.size, "the download is bigger than it says");
        let percent = (got * 100 / download.size) as u8;
        if percent != last {
            last = percent;
            progress(percent);
        }
    }
    let sum: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
    ensure!(
        sum == download.sha256,
        "the download is damaged: its checksum doesn't match"
    );
    Ok(bytes)
}

/// Puts the hon in `archive` in `target`'s place, once it has shown it runs.
async fn replace(target: PathBuf, archive: Vec<u8>, version: String) -> anyhow::Result<PathBuf> {
    let staging = staging(&target)?;
    let dir = staging.path().to_path_buf();
    let new = tokio::task::spawn_blocking(move || unpack(&archive, &dir)).await??;
    try_out(&program(&new), &version).await?;
    tokio::task::spawn_blocking(move || {
        swap(&new, &target, staging.path())?;
        Ok(target)
    })
    .await?
}

/// The program in what an update replaces.
fn program(installed: &Path) -> PathBuf {
    if cfg!(target_os = "macos") {
        installed.join("Contents/MacOS/hon-gui")
    } else {
        installed.to_path_buf()
    }
}

/// Unpacks a release's archive in `dir`, and says where the new hon is.
fn unpack(archive: &[u8], dir: &Path) -> anyhow::Result<PathBuf> {
    #[cfg(windows)]
    {
        zip::ZipArchive::new(std::io::Cursor::new(archive))?.extract(dir)?;
        Ok(dir.join("hon-gui.exe"))
    }
    #[cfg(not(windows))]
    {
        let name = archive_name();
        let file = dir.join(&name);
        fs::write(&file, archive)?;
        // ditto keeps hon.app's signature, as packaging it did.
        let (mut command, new) = if cfg!(target_os = "macos") {
            let mut ditto = std::process::Command::new("/usr/bin/ditto");
            ditto.args(["-x", "-k"]).arg(&file).arg(dir);
            (ditto, dir.join("hon.app"))
        } else {
            let mut tar = std::process::Command::new("tar");
            tar.arg("-xf").arg(&file).arg("-C").arg(dir);
            let folder = name.trim_end_matches(".tar.xz");
            (tar, dir.join(folder).join("hon-gui"))
        };
        let output = command.output().context("can't unpack the download")?;
        if !output.status.success() {
            let why = String::from_utf8_lossy(&output.stderr);
            bail!("can't unpack the download: {}", why.trim());
        }
        Ok(new)
    }
}

/// Has the new hon say its version, which it can't when it needs a newer system.
async fn try_out(program: &Path, version: &str) -> anyhow::Result<()> {
    let run = tokio::process::Command::new(program)
        .arg("--version")
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .output();
    let output = tokio::time::timeout(TRY_TIMEOUT, run)
        .await
        .context("the new version doesn't start here")?
        .context("the new version doesn't start here")?;
    let said = String::from_utf8_lossy(&output.stdout);
    if said.trim() != format!("hon-gui {version}") {
        let why = String::from_utf8_lossy(&output.stderr);
        bail!("the new version doesn't run here: {}", why.trim());
    }
    Ok(())
}

fn swap(new: &Path, target: &Path, staging: &Path) -> anyhow::Result<()> {
    if cfg!(target_os = "linux") {
        fs::rename(new, target)?;
        return Ok(());
    }
    // A folder can't be renamed over another, nor on Windows a file over a running program.
    let old = if cfg!(windows) {
        let old = replaced(target);
        let _ = fs::remove_file(&old);
        old
    } else {
        staging.join("old.app")
    };
    rename(target, &old).context("can't move the old version aside")?;
    if let Err(e) = rename(new, target) {
        rename(&old, target)
            .with_context(|| format!("hon is now at {}, move it back", old.display()))?;
        return Err(e).context("can't move the new version into place");
    }
    Ok(())
}

/// Renames a file, trying for a few seconds on Windows: there another program that has it
/// open, as a virus scanner has a new one for a moment, can keep it from moving.
fn rename(from: &Path, to: &Path) -> std::io::Result<()> {
    const DENIED: i32 = 5;
    const IN_USE: i32 = 32;
    let mut tries = 30;
    if std::env::var_os("HON_EXPERIMENT_ONCE").is_some() {
        tries = 0;
    }
    loop {
        let renamed = fs::rename(from, to);
        let in_use =
            matches!(&renamed, Err(e) if matches!(e.raw_os_error(), Some(DENIED | IN_USE)));
        #[cfg(windows)]
        if in_use {
            eprintln!(
                "experiment: {tries} left, {} {renamed:?}\n{}",
                from.display(),
                users(from)
            );
        }
        if !cfg!(windows) || !in_use || tries == 0 {
            return renamed;
        }
        tries -= 1;
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Experiment: the processes that have a file open.
#[cfg(windows)]
fn users(path: &Path) -> String {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    #[link(name = "ntdll", kind = "raw-dylib")]
    unsafe extern "system" {
        fn NtQueryInformationFile(
            file: *mut std::ffi::c_void,
            status: *mut [usize; 2],
            info: *mut usize,
            length: u32,
            class: u32,
        ) -> i32;
    }
    let file = match fs::OpenOptions::new()
        .access_mode(0x80)
        .share_mode(7)
        .open(path)
    {
        Ok(file) => file,
        Err(e) => return format!("experiment: can't ask: {e}"),
    };
    let (mut status, mut ids) = ([0usize; 2], [0usize; 512]);
    // 47 is FileProcessIdsUsingFileInformation: a count, then the ids.
    let code = unsafe {
        NtQueryInformationFile(
            file.as_raw_handle().cast(),
            &mut status,
            ids.as_mut_ptr(),
            size_of_val(&ids) as u32,
            47,
        )
    };
    let count = (ids[0] as u32 as usize).min(511);
    let mut said = format!(
        "experiment: status {code:#x}, {count} users, hon is {}",
        std::process::id()
    );
    for id in &ids[1..=count] {
        let list = std::process::Command::new("tasklist")
            .args(["/svc", "/NH", "/FI", &format!("PID eq {id}")])
            .output();
        let list = list
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .unwrap_or_default();
        said += &format!("\nexperiment: user {id}: {list}");
    }
    said
}

/// Where Windows keeps the version an update replaced, until hon starts again.
fn replaced(target: &Path) -> PathBuf {
    target.with_extension("old.exe")
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::path;
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn latest(tag: &str) -> Latest {
        serde_json::from_value(serde_json::json!({
            "tag_name": tag,
            "html_url": "https://example.com/release",
            "assets": [
                { "name": "hon-installer.sh", "size": 1, "browser_download_url": "x", "digest": null },
                {
                    "name": archive_name(),
                    "size": 20,
                    "browser_download_url": "https://example.com/hon",
                    "digest": "sha256:abc",
                },
            ],
        }))
        .unwrap()
    }

    fn release(version: &str) -> Release {
        Release::fake(version, true)
    }

    #[test]
    fn only_a_newer_release_is_offered() {
        for old in ["v0.2.2", "v0.2.1", "v0.1.9", "v0.3.0-rc.1", "nightly"] {
            assert_eq!(newer(latest(old), "0.2.2", true), None, "{old}");
        }
        for new in ["v0.2.3", "v0.2.10", "v0.10.0", "v1.0.0"] {
            let found = newer(latest(new), "0.2.2", true).unwrap();
            assert_eq!(format!("v{}", found.version), new);
            assert_eq!(found.download.unwrap().sha256, "abc");
        }
    }

    #[test]
    fn without_a_checksum_or_room_to_write_there_is_only_the_page() {
        assert_eq!(
            newer(latest("v1.0.0"), "0.2.2", false).unwrap().download,
            None
        );
        let mut unsigned = latest("v1.0.0");
        unsigned.assets[1].digest = None;
        assert_eq!(newer(unsigned, "0.2.2", true).unwrap().download, None);
        let mut missing = latest("v1.0.0");
        missing.assets.pop();
        assert_eq!(newer(missing, "0.2.2", true).unwrap().download, None);
    }

    #[test]
    fn the_bundle_is_found_from_its_program() {
        let app = bundle(Path::new("/Applications/hon.app/Contents/MacOS/hon-gui")).unwrap();
        assert_eq!(app, Path::new("/Applications/hon.app"));
        assert!(bundle(Path::new("/Users/me/.cargo/bin/hon-gui")).is_err());
    }

    #[tokio::test]
    async fn a_download_is_checked() {
        let server = MockServer::start().await;
        Mock::given(path("/hon"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(b"abc"))
            .mount(&server)
            .await;
        let good = Download {
            url: format!("{}/hon", server.uri()),
            size: 3,
            sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad".into(),
        };
        let percent = std::cell::Cell::new(0);
        assert_eq!(fetch(&good, |p| percent.set(p)).await.unwrap(), b"abc");
        assert_eq!(percent.get(), 100);

        let changed = Download {
            sha256: "00".repeat(32),
            ..good.clone()
        };
        let e = fetch(&changed, |_| {}).await.unwrap_err();
        assert!(e.to_string().contains("checksum"), "{e}");
        let longer = Download { size: 2, ..good };
        assert!(fetch(&longer, |_| {}).await.is_err());
    }

    #[tokio::test]
    async fn a_download_that_stops_says_so_briefly() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/hon", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let _ = stream.read(&mut [0; 1024]);
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\n\r\nabc");
        });
        let download = |url| Download {
            url,
            size: 6,
            sha256: "abc".into(),
        };
        let e = fetch(&download(url), |_| {}).await.unwrap_err();
        assert_eq!(format!("{e:#}"), "the connection broke off");

        let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/hon", closed.local_addr().unwrap());
        drop(closed);
        let e = fetch(&download(url), |_| {}).await.unwrap_err();
        assert_eq!(format!("{e:#}"), "can't reach GitHub");

        let server = MockServer::start().await;
        let e = fetch(&download(server.uri()), |_| {}).await.unwrap_err();
        assert_eq!(format!("{e:#}"), "GitHub answered 404 Not Found");
    }

    #[test]
    fn looking_on_its_own_fails_quietly() {
        let mut state = State::default();
        let mut notes = Vec::new();
        let failed = |asked| Msg::Checked {
            asked,
            found: Err("offline".into()),
        };
        let _ = state.update(failed(false), None, &mut notes);
        assert_eq!(state, State::Unknown);
        let _ = state.update(failed(true), None, &mut notes);
        assert_eq!(state, State::Failed("offline".into()));
        assert!(notes.is_empty());
    }

    #[test]
    fn a_failed_update_says_why_and_can_be_tried_again() {
        let mut state = State::Installing(release("1.0.0"), 40);
        let mut notes = Vec::new();
        let late = Msg::Checked {
            asked: false,
            found: Ok(None),
        };
        let _ = state.update(late, None, &mut notes);
        assert_eq!(state, State::Installing(release("1.0.0"), 40));
        let _ = state.update(Msg::Installed(Err("no room".into())), None, &mut notes);
        assert_eq!(state, State::Available(release("1.0.0")));
        assert_eq!(notes, ["Couldn't update hon to 1.0.0: no room"]);
    }

    /// A release's archive holding a script that says `says`, and the old hon it replaces.
    #[cfg(unix)]
    fn packed(dir: &Path, says: &str) -> (PathBuf, Vec<u8>) {
        use std::os::unix::fs::PermissionsExt;
        let from = dir.join("from");
        let name = archive_name();
        let (new, target) = if cfg!(target_os = "macos") {
            (from.join("hon.app"), dir.join("hon.app"))
        } else {
            let folder = name.trim_end_matches(".tar.xz");
            (from.join(folder).join("hon-gui"), dir.join("hon-gui"))
        };
        for (at, text) in [(&new, says), (&target, "old")] {
            let exe = program(at);
            fs::create_dir_all(exe.parent().unwrap()).unwrap();
            fs::write(&exe, format!("#!/bin/sh\necho {text}\n")).unwrap();
            fs::set_permissions(&exe, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let archive = dir.join(&name);
        let mut pack = if cfg!(target_os = "macos") {
            let mut ditto = std::process::Command::new("ditto");
            ditto.args(["-c", "-k", "--keepParent"]).arg(&new);
            ditto.arg(&archive);
            ditto
        } else {
            let mut tar = std::process::Command::new("tar");
            tar.arg("-cJf").arg(&archive).arg("-C").arg(&from).arg(".");
            tar
        };
        assert!(pack.status().unwrap().success());
        (target, fs::read(archive).unwrap())
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn an_update_takes_the_old_ones_place_only_when_it_runs() {
        let left = |dir: &Path| {
            let names = fs::read_dir(dir).unwrap().flatten();
            names
                .filter(|f| f.file_name().to_string_lossy().starts_with(".hon-update-"))
                .count()
        };
        let says = |target: &Path| fs::read_to_string(program(target)).unwrap();

        let dir = tempfile::tempdir().unwrap();
        let (target, archive) = packed(dir.path(), "hon-gui 1.0.0");
        let at = replace(target.clone(), archive, "1.0.0".into())
            .await
            .unwrap();
        assert_eq!(at, target);
        assert!(says(&target).contains("hon-gui 1.0.0"));
        assert_eq!(left(dir.path()), 0);

        let dir = tempfile::tempdir().unwrap();
        let (target, archive) = packed(dir.path(), "GLIBC_2.99 not found");
        let e = replace(target.clone(), archive, "1.0.0".into())
            .await
            .unwrap_err();
        assert!(e.to_string().contains("doesn't run here"), "{e}");
        assert!(says(&target).contains("old"));
        assert_eq!(left(dir.path()), 0);
    }

    #[cfg(windows)]
    #[test]
    fn a_running_program_is_moved_aside() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("hon-gui.exe");
        let new = dir.path().join("new.exe");
        let shell = PathBuf::from(std::env::var_os("ComSpec").unwrap());
        fs::copy(&shell, &target).unwrap();
        fs::write(&new, "new").unwrap();
        let mut running = std::process::Command::new(&target)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        swap(&new, &target, dir.path()).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"new");
        assert!(replaced(&target).exists());
        running.kill().unwrap();
        running.wait().unwrap();
    }
}
