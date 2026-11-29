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

A file inside a library folder opens as part of that series. You can also drop a file or
folder on the window.

With "One window" on (the default), a second `hon-gui` passes its arguments to the window
that's already open and exits. The open window listens on a local port. The port and a
random token are in `gui.instance` next to `hon.db`, and only your user can read that file.
The window ignores a handover without the right token.

## Tabs

Each series opens in a tab of its own, and the library is the first tab. Tabs close with
the x, a middle click or ⌘W (Ctrl+W). ⌘1 to ⌘9 and Ctrl+Tab switch between them. Open
tabs come back the next time hon-gui starts. Turn tabs off in Settings → Window.

## Checking screens without a window

The `snapshots` test renders screens to PNG with iced's headless renderer. It runs the app's
real tasks: searches, covers, folder scans. So point it at a copy of hon's files, and
leave out `anilist.json`, or reading to a chapter's end sends progress to AniList:

```sh
HON_HOME=/tmp/hon-copy HON_SNAPSHOTS=/tmp/shots cargo test -p hon-gui snapshots -- --ignored
```
