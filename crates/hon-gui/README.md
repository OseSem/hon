# hon-gui

hon's desktop app, built with [iced](https://iced.rs). It isn't released yet. Build it with
`cargo run -p hon-gui --release`. Plain `cargo build` skips it.

It uses the same config file, database, sources and downloads as `hon` in the terminal, so
either one picks up where the other left off.

## Opening things from other apps

hon-gui takes these arguments, so file managers, scripts and other readers can hand it
something to read:

```sh
hon-gui                                  # the library
hon-gui ~/Comics/Berserk/c012.cbz        # read a file, with the files next to it as the other chapters
hon-gui ~/Comics/Berserk/c012.cbz --page 5
hon-gui ~/Comics/Berserk                 # a series folder
hon-gui "solo leveling"                  # search for a title
hon-gui --read "solo leveling"           # read where you left off
hon-gui --read "solo leveling" --chapter 12
```

A file inside a library folder opens as part of that series. Several files open in a tab
each. You can also drop a file or folder on the window.

On Linux, [packaging/hon-gui.desktop](../../packaging/hon-gui.desktop) puts hon in your
launcher and in "Open with" for CBZ, CBR, CB7, CBT and PDF files. It runs `hon-gui` from
your `PATH`:

```sh
cp packaging/hon-gui.desktop ~/.local/share/applications/
update-desktop-database ~/.local/share/applications
```

It doesn't make hon the default app for those files. To do that for CBZ:
`xdg-mime default hon-gui.desktop application/vnd.comicbook+zip`.

With "One window" on (the default), a second `hon-gui` passes its arguments to the window
that's already open and exits. The open window listens on a local port. The port and a
random token are in `gui.instance` next to `hon.db`, and only your user can read that file.
The window ignores a handover without the right token.

## First start

The first time hon-gui starts it walks through a look, how you read, library folders and a
source repo, a step at a time, until it's been finished once. A library set up in the
terminal app shows in its folder and source steps. It waits when hon-gui starts to open a
file. `hon-gui --welcome` shows it again, and so does Settings → About → Run setup.

## Looks

Settings → Appearance has hon's own looks (near-black, Finder's graphite, light) and your
desktop's theme: Omarchy, KDE Plasma, pywal, a base16 scheme, the system's accent colour, or
a `theme.toml` that matugen, wallust or Stylix write. See
[contrib/themes](../../contrib/themes/README.md). A theme that changes on disk changes in hon
at once. On macOS the sidebar can show Liquid Glass (frosted on macOS before 26).

## Library

As in Mihon, the library holds what you add with "Add to library" on a series' page, and the
same button takes it out again. Reading a series doesn't add it; everything read is in
History, by the day it was last read. The library is kept in `hon.db` and starts empty.

## AniList

Log in to AniList and out in Settings → Tracking. The first time you read a series while
logged in, the reader opens with AniList's matches over it, as posters to pick from with a
click or ← → and Enter; "Not now" asks again after a restart. The AniList button on a
series' page changes its entry later.

When hon-gui starts, manga on your AniList list join the library, and library series with an
entry go on your list as Planning, or Reading once you've read some. An entry joins the
library once: take it out and it stays out.

## Tabs

Tabs are for reading: each series you read gets one, and the library is the first tab. A
series page opened from the library or Discover isn't a tab, and closing the reader takes its
tab away. Tabs close with the x, a middle click or ⌘W (Ctrl+W). ⌘1 to ⌘9 and Ctrl+Tab
switch between them. Open tabs come back the next time hon-gui starts. Turn tabs off in
Settings → Window.

## Checking screens without a window

The `snapshots` test renders screens to PNG with iced's headless renderer. It runs the app's
real tasks: searches, covers, folder scans. So point it at a copy of hon's files, and
leave out `anilist.json`, or reading to a chapter's end sends progress to AniList:

```sh
HON_HOME=/tmp/hon-copy HON_SNAPSHOTS=/tmp/shots cargo test -p hon-gui snapshots -- --ignored
```
