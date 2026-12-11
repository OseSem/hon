//! One hon window: a second `hon-gui` hands what it was asked to open to the one already
//! running, instead of opening a window of its own.
//!
//! The running one listens on a local port. The port and a random token are in a file only
//! the user can read, next to hon's database; a handover without the token is ignored.

use std::fs;
use std::hash::{BuildHasher, Hasher};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use futures::channel::mpsc;
use futures::stream::{Stream, StreamExt};
use serde::{Deserialize, Serialize};

use crate::Launch;

const FILE: &str = "gui.instance";
/// How long a handover may take before the window counts as gone.
const WAIT: Duration = Duration::from_millis(800);
/// Longer lines than this aren't a handover.
const MAX_LINE: u64 = 64 * 1024;

#[derive(Serialize, Deserialize)]
struct Handoff {
    token: String,
    launch: Launch,
}

/// Sends `launch` to the hon-gui whose files are in `dir`. False when none is running.
pub fn hand_over(dir: &Path, launch: &Launch) -> bool {
    let Ok(text) = fs::read_to_string(dir.join(FILE)) else {
        return false;
    };
    let Some((port, token)) = text.trim().split_once(' ') else {
        return false;
    };
    let Ok(port) = port.parse::<u16>() else {
        return false;
    };
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let Ok(mut stream) = TcpStream::connect_timeout(&address, WAIT) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(WAIT));
    let _ = stream.set_write_timeout(Some(WAIT));
    let handoff = Handoff {
        token: token.to_string(),
        launch: launch.clone(),
    };
    let Ok(line) = serde_json::to_string(&handoff) else {
        return false;
    };
    if writeln!(stream, "{line}").is_err() {
        return false;
    }
    let mut answer = String::new();
    let _ = BufReader::new(stream).take(16).read_line(&mut answer);
    answer.trim() == "ok"
}

/// Waits for later hon-guis to hand something over, until the app's end of the stream goes.
pub struct Listening {
    file: PathBuf,
    token: String,
}

/// Starts listening and writes the port file. The launches arrive through `launches()`.
pub fn listen(dir: &Path) -> anyhow::Result<Listening> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    let port = listener.local_addr()?.port();
    let token = token();
    fs::create_dir_all(dir)?;
    let file = dir.join(FILE);
    write_private(&file, &format!("{port} {token}\n"))?;
    let (tx, rx) = mpsc::unbounded();
    *LAUNCHES.lock().unwrap_or_else(|p| p.into_inner()) = Some(rx);
    let expected = token.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let Some(launch) = receive(stream, &expected) else {
                continue;
            };
            if tx.unbounded_send(launch).is_err() {
                return;
            }
        }
    });
    Ok(Listening { file, token })
}

impl Listening {
    /// A port file for `token` at `file`, with nothing listening behind it.
    #[cfg(test)]
    pub fn fake(file: PathBuf, token: &str) -> Listening {
        write_private(&file, &format!("1 {token}\n")).unwrap();
        Listening {
            file,
            token: token.to_string(),
        }
    }
}

impl Drop for Listening {
    /// Removes the port file, unless a newer hon-gui wrote its own since.
    fn drop(&mut self) {
        if fs::read_to_string(&self.file).is_ok_and(|t| t.contains(&self.token)) {
            let _ = fs::remove_file(&self.file);
        }
    }
}

fn receive(stream: TcpStream, token: &str) -> Option<Launch> {
    let _ = stream.set_read_timeout(Some(WAIT));
    let mut line = String::new();
    BufReader::new(&stream)
        .take(MAX_LINE)
        .read_line(&mut line)
        .ok()?;
    let handoff: Handoff = serde_json::from_str(&line).ok()?;
    if handoff.token != token {
        return None;
    }
    let _ = (&stream).write_all(b"ok\n");
    Some(handoff.launch)
}

static LAUNCHES: Mutex<Option<mpsc::UnboundedReceiver<Launch>>> = Mutex::new(None);

/// What later hon-guis hand over, for `Subscription::run`. Empty when not listening.
pub fn launches() -> impl Stream<Item = Launch> {
    let rx = LAUNCHES.lock().unwrap_or_else(|p| p.into_inner()).take();
    futures::stream::iter(rx).flatten()
}

/// 128 random bits as hex, from the standard library's randomly seeded hasher.
fn token() -> String {
    let part = || {
        let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
        hasher.write_u128(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos(),
        );
        hasher.write_u32(std::process::id());
        hasher.finish()
    };
    format!("{:016x}{:016x}", part(), part())
}

fn write_private(path: &Path, text: &str) -> std::io::Result<()> {
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(path)?;
    // Set on the open file, before the token goes in: a mode given to `open` only applies
    // to a file it creates, and an older one may be readable by others.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    file.write_all(text.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn write_private_tightens_an_existing_file() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("gui.instance");
        fs::write(&path, "old").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        write_private(&path, "new").unwrap();
        let mode = fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        assert_eq!(fs::read_to_string(&path).unwrap(), "new");
    }

    #[test]
    fn a_second_launch_reaches_the_first_with_the_token_only() {
        let dir = tempfile::tempdir().unwrap();
        let launch = Launch::parse(["--read", "Berserk"].iter().map(|s| s.to_string()));
        assert!(!hand_over(dir.path(), &launch), "nothing running yet");

        let listening = listen(dir.path()).unwrap();
        let mut launches = Box::pin(launches());
        assert!(hand_over(dir.path(), &launch));
        let got = futures::executor::block_on(launches.next()).unwrap();
        assert_eq!(got, launch);

        // A wrong token is turned away.
        let text = fs::read_to_string(dir.path().join(FILE)).unwrap();
        let port = text.split(' ').next().unwrap();
        fs::write(dir.path().join(FILE), format!("{port} wrong\n")).unwrap();
        assert!(!hand_over(dir.path(), &launch));
        fs::write(dir.path().join(FILE), &text).unwrap();

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(dir.path().join(FILE))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o077, 0, "only the user reads the token");
        }
        drop(listening);
        assert!(!dir.path().join(FILE).exists());
    }

    #[test]
    fn tokens_differ() {
        assert_ne!(token(), token());
        assert_eq!(token().len(), 32);
    }
}
