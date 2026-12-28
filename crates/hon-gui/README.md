<h1 align="center">hon for the desktop</h1>

<p align="center">
  A manga, comic and light novel reader with a library, a proper page reader and no browser
  engine inside.
</p>

<p align="center">
  <a href="#install">Install</a> ·
  <a href="#reading">Reading</a> ·
  <a href="#light-novels">Light novels</a> ·
  <a href="#opening-files-from-other-apps">Opening files</a> ·
  <a href="#looks">Looks</a> ·
  <a href="#anilist">AniList</a> ·
  <a href="#backup">Backup</a>
</p>

![hon-gui's home screen, continuing Pepper&Carrot chapter 4](../../docs/images/desktop-home.jpg)

<p>
  <img src="../../docs/images/desktop-series.jpg" alt="A series page in hon-gui with its chapter list" width="49%">
  <img src="../../docs/images/desktop-reader.jpg" alt="Two pages side by side in hon-gui's reader" width="49%">
</p>

hon-gui is the desktop half of hon, written in Rust with [gpui](https://gpui.rs). It reads
from the same sources as [hon in the terminal](../hon), and from the comics already on your
disk. Both apps share one config file, database and download folder, so either one picks
up where the other stopped.

## Install

| Platform | How |
| --- | --- |
| macOS (Homebrew) | `brew install --cask OseSem/tap/hon-gui` |
| macOS | `hon-gui-macos.zip` from the [releases page](https://github.com/OseSem/hon/releases), for Apple silicon and Intel |
| Linux | `hon-gui-x86_64-unknown-linux-gnu.tar.xz`, or the `aarch64` one, from the releases page |
| Windows | `hon-gui-x86_64-pc-windows-msvc.zip` from the releases page |
| Anywhere with Rust | `cargo install --locked --git https://github.com/OseSem/hon hon-gui` |

hon-gui has mostly been used on macOS. The Linux and Windows builds are new, so please
[open an issue](https://github.com/OseSem/hon/issues) when something's off there.

### macOS

The zip holds `hon.app`; move it to Applications. It isn't notarized by Apple, so the first
time you open it macOS says it can't check hon for malware. Click Done, then Open Anyway
under System Settings → Privacy & Security. Or clear the flag in a terminal:

```sh
xattr -dr com.apple.quarantine /Applications/hon.app
```

The Homebrew cask does that for you, and also puts `hon-gui` on your `PATH`.

To build `hon.app` yourself, [packaging/macos/bundle.sh](../../packaging/macos/bundle.sh)
builds hon-gui and puts it in `~/Applications`, so Spotlight, Launchpad and the Dock start
it. Pass a folder to put it somewhere else, such as `/Applications`. Run it again to update.

### Linux

The archive holds `hon-gui` and `hon-gui.desktop`. It needs glibc 2.35 or newer (Ubuntu
22.04, Debian 12, Fedora 36 and later). Put `hon-gui` on your `PATH`, for example in
`~/.local/bin`, and see [Opening files from other apps](#opening-files-from-other-apps) for
the desktop file.

### New versions

hon-gui from the releases page or the Homebrew cask updates itself. When there's a new
version, a button for it shows at the bottom of the sidebar and under Settings → About.
Click it to install the update, then restart when it suits you. A switch there turns off the
look for a new version when hon starts.

hon checks the download against the checksum GitHub lists, and starts the new version once to
see that it runs, before it replaces the old one. When hon can't write to the folder it's in,
the button opens the releases page instead. Versions up to 0.2.2 can't do this yet, so get the
next one by hand or with `brew upgrade --cask hon-gui`.

A hon-gui you built yourself doesn't look for new versions. Packagers get that too, unless they
build with the `self-update` feature.

### From source

The latest stable Rust (gpui follows it; 1.100 today) and a C compiler. On macOS you also
need Xcode and its Metal shader compiler (`xcodebuild -downloadComponent MetalToolchain`).
On Linux, install the libraries gpui draws with; on Debian and Ubuntu:

```sh
sudo apt install libfontconfig-dev libwayland-dev libxkbcommon-dev libxcb1-dev libxkbcommon-x11-dev libvulkan1
```

A plain `cargo build` at the top of the repo skips hon-gui, so name it:

```sh
git clone https://github.com/OseSem/hon
cd hon
cargo install --locked --path crates/hon-gui
```

The first start walks you through a look, how you read, your comic folders and a source
repo, one step at a time. `hon-gui --welcome` or Settings → About → Run setup shows it again.

## Reading

- Read a long strip or turn pages, one at a time or two side by side, left to right or
  right to left. Each series remembers whether it's a strip or pages.
- Read on from one chapter into the next. In the strip, the next chapter loads under the
  one you're reading, after a short break, and scrolling up past the first page loads the
  one before. In pages, turning past the last page opens the next chapter and turning back
  from the first opens the one before. Settings → Reading turns this off, so each chapter
  stops at its end.
- Fit to the window, its width or its height. In page mode, Z or a double-click zooms in
  and the wheel zooms from there; in the strip, + and − change the width. G shows a
  magnifying glass, or shows it while held if you choose that in the reading settings.
- Click the page to turn it. The reading settings draw each click layout, so you can see
  which part goes back and which goes on. Clicks can also leave the bars alone, so only
  Tab hides them.
- Crop white borders and change brightness, warmth or contrast. Greyscale and invert are
  there too.
- Bookmark pages, auto-scroll, rotate, save a page as an image, go full screen.
- `?` lists every key.

Comics you already have show up as the Local source. Add their folders under Settings →
Library. hon reads CBZ, ZIP, PDF and folders of images, and CBR, CB7 and CBT through
`bsdtar`. The [terminal README](../hon#comics-on-disk) explains how folders and file names
turn into series and chapters.

### Light novels

Light novels come from novel sources and from the EPUB files in your library folders. The
library, Home and Discover show them next to manga, and the library's Manga and Novels
buttons show one kind. The [terminal README](../hon#novels-on-disk) explains how EPUB files
turn into series and volumes.

- Scroll through the text or turn pages, one or two at a time. The next chapter follows by
  itself in both.
- Aa sets the font, size, line spacing, margins and paper colour, for every novel at once.
- The first novel you open asks which font to use: a serif your system has, or Literata,
  which hon downloads from its designers' repo on GitHub (1.3 MB). hon downloads no font
  unless you ask, and you can change your mind under Aa.
- hon remembers the paragraph you stopped at, so making the text bigger doesn't lose it.
  Bookmarks point at a paragraph too.
- The headphones read the chapter aloud and go on to the next one, with the paragraph being
  read marked. hon uses your system's voices: the ones macOS and Windows have, and on
  Linux those of Speech Dispatcher (`speech-dispatcher`) or `espeak-ng`, one of which has
  to be installed. The text goes to that program on your computer, and hon sends it nowhere
  else.
- `/` finds words in the chapter, and the contents list every volume.
- Chapters from a source download as EPUB. Export as EPUB on the series' page joins what's
  downloaded, or every chapter, into one book for an e-reader.

### Discover

Discover shows the manga and novels trending on AniList, and has a tab for each source with
lists of its own, such as popular and latest. A list loads more as you scroll. Pick a series to open it
on that source.

### Source settings

A source with something to set, such as which image server to use, has a settings button on
the Sources screen.

### Library and history

As in Mihon, the library holds what you add with "Add to library" on a series' page, and
the same button takes it out again. Reading a series doesn't add it. Everything you've
read is in History, by the day you last read it.

Sort the library into categories of your own with New category (Edit once you have some) at
the top of the Library screen. There you also rename them, drag them into order and delete
them. Each one is a tab under All, Reading and Downloaded, and All always has every series.
A series can be in several, or in none. Choose them with the button beside "In library" on
its page, or right-click it in the library.

"Add to library" asks for a series' categories once you have any. "New series go to", under
Edit, can answer for you: always one category, or none. Series that join from AniList don't
ask. Deleting a category keeps its series in the library, with your progress. A series you
take out of the library gets its categories back when you add it again.

### Downloads

The button at the end of each chapter downloads it, and the Download menu on a series' page
takes the next 1, 5 or 10 unread chapters, every unread one, or all of them. Chapters
download one at a time, in the format and folder set under Settings → Library, and
Downloads in the sidebar shows how far along they are while any are waiting or failed.
A downloaded chapter reads from disk, and its trash button deletes it.

### Updates

When hon-gui starts, at most once an hour, it looks up every library series on the sources
it was found on and lists the chapters that are new since the last look under Updates.
Check now looks again, and Settings → Library turns the look at start off. Library covers
show how many chapters are unread.

### Tabs

Each series you read gets a tab, and the library is the first tab. A series page you only
looked at doesn't get one. ⌘W (Ctrl+W) or a middle click closes a tab, and ⌘1 to ⌘9 or
Ctrl+Tab switch. Tabs come back the next time hon-gui starts. Settings → Window turns them
off.

## Opening files from other apps

File managers, scripts and other readers can hand hon-gui something to read:

```sh
hon-gui                                  # the library
hon-gui ~/Comics/Berserk/c012.cbz        # a file, with the files next to it as the other chapters
hon-gui ~/Comics/Berserk/c012.cbz --page 5
hon-gui ~/Comics/Berserk                 # a series folder
hon-gui ~/Books/overlord-v03.epub        # a novel, where you stopped or from its start
hon-gui "solo leveling"                  # search for a title
hon-gui --read "solo leveling"           # carry on where you stopped
hon-gui --read "solo leveling" --chapter 12
```

A file inside a library folder opens as part of its series, and several files open in a
tab each. Dropping a file or folder on the window works too.

With "One window" on, which is the default, a second `hon-gui` passes its arguments to the
open window and exits. The window listens on a local port. The port and a random token sit
in `gui.instance` next to `hon.db`, readable only by you, and the window ignores a handover
without the token.

From the terminal app, `viewer = "hon-gui"` sends `hon read` and the chapter list straight
here, without downloading first. See
[Reading in hon-gui](../hon#reading-in-hon-gui).

On Linux, `hon-gui.desktop` adds hon to your launcher and to "Open with" for CBZ, CBR, CB7,
CBT, PDF and EPUB files. It's in the Linux download, and in the repo under
[packaging](../../packaging/hon-gui.desktop):

```sh
cp hon-gui.desktop ~/.local/share/applications/
update-desktop-database ~/.local/share/applications
```

This can make hon the default app for those files. Apps in `~/.local/share/applications`
come before the system's, so hon wins every type your `~/.config/mimeapps.list` doesn't
set. Check a type with `xdg-mime query default application/vnd.comicbook+zip`. To keep
your reader, set it again, for example
`xdg-mime default YACReader.desktop application/vnd.comicbook+zip`. Put `hon-gui.desktop`
there instead to make hon the default on purpose.

On macOS, `hon.app` isn't in Finder's "Open with" yet, because hon-gui doesn't read the
files Finder hands an app. Drop them on the window instead.

## Looks

Settings → Appearance has hon's own looks (near-black, Finder's graphite and light) and can
follow your desktop's theme instead: Omarchy, KDE Plasma, pywal, a base16 scheme, the
system accent colour, or a `theme.toml` from matugen, wallust or Stylix. See
[contrib/themes](../../contrib/themes/README.md). When the theme file changes, hon changes
with it. On macOS the whole window can sit on Liquid Glass, or a frosted blur before
macOS 26. The pages you read stay solid.

## AniList

Log in and out under Settings → Tracking. The first time you read a series while logged in,
the reader shows AniList's matches as posters. Click one, or use ← → and Enter. "Not now"
asks again after a restart, and the AniList button on a series' page changes the entry
later.

When hon-gui starts, manga and novels on your AniList list join the library. Library series with an
entry go on your list as Planning, or as Reading once you've read some. An entry joins the
library once, so one you take out stays out.

Banners, scores, genres and synopses come from AniList too, whether you're logged in or not,
and so do covers unless a series folder has its own `cover.jpg`. A series opened from a
source's list shows that source's cover where AniList has none. A switch in Settings turns
every AniList lookup off, and covers then come from the source or the first page.

## Backup

Settings → Backup saves your library, categories, progress, bookmarks and settings to a zip,
and restores one from this computer or another. Pick Merge to add the backup to what's here,
or Replace to swap it in. A backup's source repos and viewer command stay off until you turn
them on. [Backup in hon for the terminal](../hon#backup) uses the same files and lists what
goes in them.

hon-gui backs up what you have before it restores. It waits for downloads and for the look
for new chapters to finish, and every other hon has to be closed.

## Rendering screens without a window

The `snapshots` tests render screens to PNG in an off-screen gpui window (only tried on macOS). They run the
app's real tasks (searches, covers, folder scans), so point them at a copy of hon's files.
Leave out `anilist.json`, or reading to the end of a chapter sends progress to AniList:

```sh
HON_HOME=/tmp/hon-copy HON_SNAPSHOTS=/tmp/shots cargo test -p hon-gui snapshots -- --ignored --test-threads=1
```

`browse::tests::browsing` renders Discover's source tabs and a source's settings from a
made-up source it serves itself, so it needs only `HON_SNAPSHOTS`.

`snapshots::readme` makes this page's screenshots. Its doc comment says how to set up the
library it expects.

## License

hon-gui is [GPL-3.0-only](../../LICENSE). The screenshots show
[Pepper&Carrot](https://www.peppercarrot.com) by David Revoy, licensed
[CC BY 4.0](https://creativecommons.org/licenses/by/4.0/).
