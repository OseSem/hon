//! Reading aloud with the voices the computer has: `say` on macOS, Speech Dispatcher or
//! eSpeak on Linux, and Windows' own.
//!
//! Each paragraph is one run of the system's speaker. The one for the paragraph after is
//! started early and waits for its text, so there's no pause for it to load. Text goes in
//! on standard input or as an argument of its own, never through a shell.

use std::process::Stdio;
use std::sync::LazyLock;
use std::time::Duration;

use futures::channel::mpsc::{Receiver, Sender, channel};
use futures::{SinkExt, Stream};
use tokio::io::AsyncWriteExt;
use tokio::process::{Child, Command};
use tokio::runtime::Handle;
use tokio::sync::watch;

/// Turns true as hon quits. Whatever is reading aloud holds a receiver until it's silent.
static QUITTING: LazyLock<watch::Sender<bool>> = LazyLock::new(|| watch::Sender::new(false));

/// Silences what's being read, which would otherwise go on to the end of its paragraph
/// after hon is gone.
pub fn quit(rt: &Handle) {
    QUITTING.send_replace(true);
    rt.block_on(async {
        let _ = tokio::time::timeout(Duration::from_millis(500), QUITTING.closed()).await;
    });
}

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// It started on the paragraph with this number.
    Started(usize),
    /// It has read them all.
    Finished,
    Failed(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Voice {
    /// `None` is the system's own choice.
    pub name: Option<String>,
    /// A multiple of the voice's own speed.
    pub rate: f32,
}

/// Which program speaks.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Speaker {
    Say,
    Dispatcher,
    Espeak,
    PowerShell,
}

/// Reads its text from standard input until it ends, as UTF-8 whatever the system's own
/// encoding is. The voice comes from the environment, so its name is never code.
const POWERSHELL: &str = "\
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Speech
$s = New-Object System.Speech.Synthesis.SpeechSynthesizer
if ($env:HON_VOICE) { $s.SelectVoice($env:HON_VOICE) }
$s.Rate = [int]$env:HON_RATE
$in = New-Object System.IO.StreamReader([Console]::OpenStandardInput(), [Text.Encoding]::UTF8)
$s.Speak($in.ReadToEnd())";

const POWERSHELL_VOICES: &str = "\
[Console]::OutputEncoding = [Text.Encoding]::UTF8
Add-Type -AssemblyName System.Speech
(New-Object System.Speech.Synthesis.SpeechSynthesizer).GetInstalledVoices() | \
ForEach-Object { $_.VoiceInfo.Name }";

fn installed(program: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|paths| std::env::split_paths(&paths).any(|dir| dir.join(program).is_file()))
}

impl Speaker {
    fn find() -> Result<Speaker, String> {
        if cfg!(target_os = "macos") {
            return Ok(Speaker::Say);
        }
        if cfg!(windows) {
            return Ok(Speaker::PowerShell);
        }
        if installed("spd-say") {
            return Ok(Speaker::Dispatcher);
        }
        if installed("espeak-ng") {
            return Ok(Speaker::Espeak);
        }
        Err("Reading aloud needs speech-dispatcher or espeak-ng installed.".into())
    }

    /// Whether the text goes in on standard input, so it can be started before it's known.
    fn waits(self) -> bool {
        self != Speaker::Dispatcher
    }

    fn command(self, voice: &Voice) -> Command {
        let rate = voice.rate;
        let mut c;
        match self {
            Speaker::Say => {
                c = Command::new("/usr/bin/say");
                c.args(["-f", "-", "-r", &format!("{:.0}", 175.0 * rate)]);
                if let Some(name) = &voice.name {
                    c.args(["-v", name]);
                }
            }
            Speaker::Dispatcher => {
                c = Command::new("spd-say");
                // Its rate runs from -100 to 100; 0 is the voice's own.
                let rate = ((rate.log2() * 60.0).round() as i32).clamp(-100, 100);
                c.args(["--wait", "--rate", &rate.to_string()]);
                if let Some(name) = &voice.name {
                    c.args(["--synthesis-voice", name]);
                }
            }
            Speaker::Espeak => {
                c = Command::new("espeak-ng");
                c.args(["--stdin", "-s", &format!("{:.0}", 175.0 * rate)]);
                if let Some(name) = &voice.name {
                    c.args(["-v", name]);
                }
            }
            Speaker::PowerShell => {
                c = Command::new("powershell.exe");
                c.args(["-NoProfile", "-NonInteractive", "-Command", POWERSHELL]);
                // From -10 to 10, where 10 is about three times as fast.
                let rate = ((rate.log2() * 6.3).round() as i32).clamp(-10, 10);
                c.env("HON_RATE", rate.to_string());
                c.env("HON_VOICE", voice.name.as_deref().unwrap_or(""));
            }
        }
        quiet(&mut c);
        c.stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        c
    }
}

/// No console window of its own on Windows.
fn quiet(_c: &mut Command) {
    #[cfg(windows)]
    _c.creation_flags(0x0800_0000);
}

/// A speaker started and waiting for its text.
struct Waiting(Child);

fn start(speaker: Speaker, voice: &Voice) -> Result<Waiting, String> {
    let child = speaker.command(voice).stdin(Stdio::piped()).spawn();
    child
        .map(Waiting)
        .map_err(|e| format!("Couldn't start reading aloud: {e}"))
}

impl Waiting {
    async fn say(mut self, text: &str) -> Result<(), String> {
        if let Some(mut stdin) = self.0.stdin.take() {
            // One that stopped already says why below.
            let _ = stdin.write_all(text.as_bytes()).await;
            let _ = stdin.shutdown().await;
        }
        finished(self.0).await
    }
}

async fn finished(child: Child) -> Result<(), String> {
    let out = child
        .wait_with_output()
        .await
        .map_err(|e| format!("Couldn't read aloud: {e}"))?;
    if out.status.success() {
        return Ok(());
    }
    let said = String::from_utf8_lossy(&out.stderr);
    let why = said.lines().map(str::trim).find(|l| !l.is_empty());
    Err(format!(
        "Couldn't read aloud: {}",
        why.unwrap_or("the voice stopped")
    ))
}

/// Speech Dispatcher speaks in a process of its own, which goes on when `spd-say` is
/// stopped: tells it to be quiet when dropped.
struct Hush;

impl Drop for Hush {
    fn drop(&mut self) {
        let mut c = std::process::Command::new("spd-say");
        c.arg("--stop")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        // Waited for on its own thread, so it doesn't stay behind as a zombie.
        if let Ok(mut child) = c.spawn() {
            std::thread::spawn(move || child.wait());
        }
    }
}

/// Text as the speaker should get it. `say` takes `[[…]]` as commands to itself, and
/// a line break inside a paragraph is no pause.
fn spoken(text: &str) -> String {
    text.replace("[[", "[ [").replace(['\n', '\r', '\0'], " ")
}

/// Whether there's anything to say in `text`, not only `* * *` and the like.
pub fn speakable(text: &str) -> bool {
    text.chars().any(char::is_alphanumeric)
}

/// Reads `paragraphs` aloud, each with a number to know it by. Dropping the stream stops
/// it. Needs the tokio runtime.
// Tests of the reader pretend instead, so only macOS's own test calls this.
#[cfg_attr(test, allow(dead_code))]
pub fn speak(paragraphs: Vec<(usize, String)>, voice: Voice) -> impl Stream<Item = Event> + Send {
    let (tx, rx): (_, Receiver<Event>) = channel(4);
    let work = async move {
        let mut quitting = QUITTING.subscribe();
        tokio::select! {
            _ = quitting.wait_for(|q| *q) => {}
            () = read(paragraphs, voice, tx) => {}
        }
    };
    // Driven by whoever reads the events, so it's gone with them.
    futures::stream::select(
        rx,
        futures::StreamExt::filter_map(futures::stream::once(work), |()| std::future::ready(None)),
    )
}

/// As [`speak`], without a sound and at once, for tests of what goes along with it.
#[cfg(test)]
pub fn pretend(paragraphs: Vec<(usize, String)>, _: Voice) -> impl Stream<Item = Event> + Send {
    let said = paragraphs.into_iter().map(|(i, _)| Event::Started(i));
    futures::stream::iter(said.chain([Event::Finished]))
}

async fn read(paragraphs: Vec<(usize, String)>, voice: Voice, mut tx: Sender<Event>) {
    let speaker = match Speaker::find() {
        Ok(speaker) => speaker,
        Err(e) => {
            let _ = tx.send(Event::Failed(e)).await;
            return;
        }
    };
    let _hush = (speaker == Speaker::Dispatcher).then_some(Hush);
    let mut next: Option<Waiting> = None;
    let mut left = paragraphs.into_iter().peekable();
    while let Some((i, text)) = left.next() {
        let text = spoken(&text);
        let said = async {
            if !speaker.waits() {
                let mut c = speaker.command(&voice);
                c.stdin(Stdio::null()).arg("--").arg(&text);
                let child = c
                    .spawn()
                    .map_err(|e| format!("Couldn't start reading aloud: {e}"))?;
                return finished(child).await;
            }
            let now = match next.take() {
                Some(ready) => ready,
                None => start(speaker, &voice)?,
            };
            if left.peek().is_some() {
                next = start(speaker, &voice).ok();
            }
            now.say(&text).await
        };
        if tx.send(Event::Started(i)).await.is_err() {
            return;
        }
        if let Err(e) = said.await {
            let _ = tx.send(Event::Failed(e)).await;
            return;
        }
    }
    let _ = tx.send(Event::Finished).await;
}

/// The voices there are to choose from, by name.
pub async fn voices() -> Vec<String> {
    let Ok(speaker) = Speaker::find() else {
        return Vec::new();
    };
    let mut c = match speaker {
        Speaker::Say => {
            let mut c = Command::new("/usr/bin/say");
            c.args(["-v", "?"]);
            c
        }
        Speaker::Dispatcher => {
            let mut c = Command::new("spd-say");
            c.arg("--list-synthesis-voices");
            c
        }
        Speaker::Espeak => {
            let mut c = Command::new("espeak-ng");
            c.arg("--voices");
            c
        }
        Speaker::PowerShell => {
            let mut c = Command::new("powershell.exe");
            c.args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                POWERSHELL_VOICES,
            ]);
            c
        }
    };
    quiet(&mut c);
    let out = c.stdin(Stdio::null()).kill_on_drop(true).output().await;
    let out = out.map(|o| String::from_utf8_lossy(&o.stdout).into_owned());
    names(speaker, &out.unwrap_or_default())
}

/// The voices' names out of what the speaker lists.
fn names(speaker: Speaker, list: &str) -> Vec<String> {
    let mut names: Vec<String> = match speaker {
        // `Bad News           en_US    # Hello! My name is Bad News.`
        Speaker::Say => list
            .lines()
            .filter_map(|l| {
                let (voice, _) = l.split_once('#')?;
                let (name, _language) = voice.trim_end().rsplit_once(char::is_whitespace)?;
                Some(name.trim().to_string())
            })
            .collect(),
        // A header, then `NAME LANGUAGE VARIANT` in columns; names have no spaces.
        Speaker::Dispatcher => list
            .lines()
            .skip(1)
            .filter_map(|l| Some(l.split_whitespace().next()?.to_string()))
            .collect(),
        // A header, then `Pty Language Age/Gender VoiceName File Other`: chosen by language.
        Speaker::Espeak => list
            .lines()
            .skip(1)
            .filter_map(|l| Some(l.split_whitespace().nth(1)?.to_string()))
            .collect(),
        Speaker::PowerShell => list.lines().map(|l| l.trim().to_string()).collect(),
    };
    names.retain(|n| !n.is_empty());
    let mut seen = std::collections::HashSet::new();
    names.retain(|n| seen.insert(n.clone()));
    names
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn voices_are_read_from_what_each_speaker_lists() {
        let say = "Albert              en_US    # Hello! My name is Albert.\n\
                   Bad News            en_US    # Hello! My name is Bad News.\n\
                   Eddy (English (UK)) en_GB    # Hello! My name is Eddy.\n";
        assert_eq!(
            names(Speaker::Say, say),
            ["Albert", "Bad News", "Eddy (English (UK))"]
        );
        let spd = "NAME LANGUAGE VARIANT\nEnglish+Annie en none\nDutch nl none\n";
        assert_eq!(names(Speaker::Dispatcher, spd), ["English+Annie", "Dutch"]);
        let espeak = "Pty Language Age/Gender VoiceName File Other Languages\n \
                      5  af  --/M  Afrikaans  gmw/af\n 5  en-gb  --/M  English  gmw/en (en 2)\n";
        assert_eq!(names(Speaker::Espeak, espeak), ["af", "en-gb"]);
        let windows = "Microsoft David Desktop\r\nMicrosoft Zira Desktop\r\n";
        assert_eq!(
            names(Speaker::PowerShell, windows),
            ["Microsoft David Desktop", "Microsoft Zira Desktop"]
        );
    }

    #[test]
    fn text_cant_give_the_speaker_commands() {
        assert_eq!(spoken("[[rate 900]] Hi\nyou"), "[ [rate 900]] Hi you");
        assert!(speakable("“No.”"));
        assert!(!speakable("* * *"));
    }

    /// Blank paragraphs, which the voice starts and finishes without a sound.
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn paragraphs_are_read_in_order() {
        use futures::StreamExt;
        let voice = Voice {
            name: None,
            rate: 3.0,
        };
        let none = speak(Vec::new(), voice.clone());
        assert_eq!(none.collect::<Vec<_>>().await, [Event::Finished]);
        let blank = vec![(4, " ".into()), (7, " ".into())];
        let read: Vec<Event> = speak(blank, voice).collect().await;
        assert_eq!(
            read,
            [Event::Started(4), Event::Started(7), Event::Finished]
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_speaker_that_fails_says_why() {
        let run = |script: &str| {
            let mut c = Command::new("/bin/sh");
            c.args(["-c", script]).stderr(Stdio::piped());
            finished(c.spawn().unwrap())
        };
        assert_eq!(run("true").await, Ok(()));
        let why = run("echo >&2; echo no such voice >&2; exit 1").await;
        assert_eq!(why, Err("Couldn't read aloud: no such voice".into()));
        let why = run("exit 1").await;
        assert_eq!(why, Err("Couldn't read aloud: the voice stopped".into()));
    }
}
