pub mod opencomic;

use std::path::Path;
use std::process::{Command, Stdio};

use anyhow::{Context, anyhow, bail};
use hon_core::model::{ChapterNo, Kind};

/// Splits `viewer` shell-style and appends `extra` as the last arguments.
pub fn viewer_command(viewer: &str, extra: Vec<String>) -> anyhow::Result<(String, Vec<String>)> {
    let mut args =
        shlex::split(viewer).ok_or_else(|| anyhow!("viewer {viewer:?} has unbalanced quotes"))?;
    if args.is_empty() {
        bail!("viewer is empty");
    }
    let program = args.remove(0);
    args.extend(extra);
    Ok((program, args))
}

/// Whether the `viewer` command runs hon's desktop app, which reads chapters from their
/// source itself and saves progress in hon's database, so nothing needs downloading first.
pub fn is_hon_gui(viewer: Option<&str>) -> bool {
    let Some(Ok((program, _))) = viewer.map(|v| viewer_command(v, Vec::new())) else {
        return false;
    };
    // Split by hand: a Windows path's backslashes aren't separators elsewhere.
    let name = program.rsplit(['/', '\\']).next().unwrap_or(&program);
    let name = name.to_ascii_lowercase();
    name.strip_suffix(".exe").unwrap_or(&name) == "hon-gui"
}

/// Opens the `kind` series `title` at chapter `n` in hon's desktop app (`viewer`).
pub fn open_in_hon_gui(viewer: &str, title: &str, n: ChapterNo, kind: Kind) -> anyhow::Result<()> {
    spawn(viewer, hon_gui_args(title, n, kind))
}

fn hon_gui_args(title: &str, n: ChapterNo, kind: Kind) -> Vec<String> {
    let mut args = vec![
        "--read".into(),
        title.into(),
        "--chapter".into(),
        n.to_string(),
    ];
    if kind == Kind::Novel {
        args.push("--novel".into());
    }
    args
}

/// Opens the chapter at `path` like `open_in_viewer`, except that OpenComic gets what
/// `opencomic::args` says, going by the `config.json` in its storage folder `opencomic`.
pub fn open_chapter(
    path: &Path,
    viewer: Option<&str>,
    opencomic: Option<&Path>,
) -> anyhow::Result<()> {
    match viewer {
        Some(viewer) if opencomic::is_opencomic(Some(viewer)) => {
            let config = opencomic::read_config(opencomic);
            spawn(viewer, opencomic::args(path, config.as_deref()))
        }
        _ => open_in_viewer(path, viewer),
    }
}

/// Opens `path` with `viewer`, or the OS default app when unset. Never waits for it.
pub fn open_in_viewer(path: &Path, viewer: Option<&str>) -> anyhow::Result<()> {
    let Some(viewer) = viewer else {
        return open::that_detached(path).with_context(|| format!("opening {}", path.display()));
    };
    spawn(viewer, vec![path.to_string_lossy().into_owned()])
}

/// Starts `viewer` with `extra` appended to its arguments. Never waits for it.
fn spawn(viewer: &str, extra: Vec<String>) -> anyhow::Result<()> {
    let (program, args) = viewer_command(viewer, extra)?;
    let mut command = Command::new(&program);
    command
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    detach(&mut command);
    let mut child = command
        .spawn()
        .with_context(|| format!("starting viewer {program:?}"))?;
    // Reap it when it exits so long reading sessions don't pile up zombies.
    std::thread::spawn(move || child.wait());
    Ok(())
}

/// Own process group, so Ctrl-C or closing hon's terminal doesn't kill the viewer.
#[cfg(unix)]
fn detach(command: &mut Command) {
    use std::os::unix::process::CommandExt;
    command.process_group(0);
}

#[cfg(windows)]
fn detach(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    command.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hon_gui_is_recognised_by_its_program() {
        assert!(is_hon_gui(Some("hon-gui")));
        assert!(is_hon_gui(Some("/usr/local/bin/hon-gui")));
        assert!(is_hon_gui(Some(r#""C:\Program Files\hon\hon-gui.exe""#)));
        assert!(!is_hon_gui(Some("open -a YACReader")));
        assert!(!is_hon_gui(Some("hon")));
        assert!(!is_hon_gui(None));
        let n = ChapterNo::parse("12.5").unwrap();
        assert_eq!(
            viewer_command("hon-gui", hon_gui_args("Re:Zero", n, Kind::Manga))
                .unwrap()
                .1,
            ["--read", "Re:Zero", "--chapter", "12.5"]
        );
        let n = ChapterNo::parse_key("3:7").unwrap();
        assert_eq!(
            hon_gui_args("Re:Zero", n, Kind::Novel),
            ["--read", "Re:Zero", "--chapter", "3:7", "--novel"]
        );
    }

    #[test]
    fn viewer_command_splits_and_appends() {
        assert_eq!(
            viewer_command("open -a 'YACReader'", vec!["/x/a b.pdf".into()]).unwrap(),
            (
                "open".into(),
                vec!["-a".into(), "YACReader".into(), "/x/a b.pdf".into()]
            )
        );
        assert!(viewer_command("open 'unterminated", vec!["/x".into()]).is_err());
        // The README's Windows example: quoting keeps the backslashes.
        let sumatra = r"C:\Program Files\SumatraPDF\SumatraPDF.exe";
        for viewer in [format!("\"{sumatra}\""), format!("'{sumatra}'")] {
            assert_eq!(
                viewer_command(&viewer, vec![r"C:\m\a.pdf".into()]).unwrap(),
                (sumatra.into(), vec![r"C:\m\a.pdf".into()])
            );
        }
        assert_ne!(
            viewer_command(sumatra, vec!["x".into()]).unwrap().0,
            sumatra,
            "unquoted, shell-style splitting mangles the path"
        );
        assert!(viewer_command("  ", vec!["/x".into()]).is_err());
    }
}
