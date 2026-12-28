# Changelog

## Unreleased

### Added

- Light novels, in both apps. hon reads the EPUB files in your library folders, and source
  plugins can offer novels (`kind = "novel"`, plugin `api = 3`). A novel shows as text, its
  chapters can sit in volumes (`3:7` is volume 3, chapter 7), and hon remembers the
  paragraph you stopped at. AniList keeps track of novels too.
- hon-gui scrolls a novel or turns its pages, with your font, size, spacing, margins and
  paper colour. It has a contents list, bookmarks, search in the chapter and auto-scroll,
  and reads aloud with your system's voices. The first novel you open asks whether to use
  your system's serif font or download Literata (1.3 MB).
- `hon read` shows novels in the terminal, `hon download` saves their chapters as EPUB, and
  `hon export` joins them into one book. In hon-gui that's Export as EPUB on the series'
  page. `text_width` in `config.toml` sets how wide the terminal shows the text.
- `--novel` for `hon read` and `hon download`, for a novel with the same title as a manga.
- `hon backup` saves your library, categories, reading progress, bookmarks, settings, AniList
  links and list of sources to a zip. `hon restore` brings it back, here or on another
  computer. It adds to what you have, or takes its place with `--replace`, and backs up what
  was there first. The [README](https://github.com/OseSem/hon/tree/main/crates/hon#backup) has the
  details.
- hon-gui does the same under Settings → Backup.
- Sources can have settings, such as which image server to use. Change them in hon-gui under
  Sources, or with `hon source settings <id> <setting> <value>`. They stay when a source
  updates.
- Source plugins can offer lists to browse and settings, with `api = 2`. Plugins with
  `api = 1` work as before. [Writing source plugins](https://github.com/OseSem/hon/blob/main/docs/plugins.md)
  describes both, and `hon source test` has `--browse`, `--from` and `--set` to try them.
- Chapters downloaded as `.cbz` contain a `ComicInfo.xml` with the series, chapter number,
  title and language, so Komga, Kavita, YACReader and similar apps show them right. Files
  you already have aren't changed.
- Local series read `ComicInfo.xml` from `.cbz`, `.zip` and image folders, for chapter
  titles and for the numbers of files whose names don't give one. Numbers in file names
  still come first, so your progress stays where it is. The exception is a series hon had
  to number in name order: when `ComicInfo.xml` numbers its files, those numbers are used
  now, and chapters you read there may need marking again.

### Reading in the terminal

- Reading takes far less memory. On a Mac, 18 pages into a chapter hon went from 294 MB to
  6 MB, and 18 screens into a long strip from 480 MB to 9 MB. It no longer grows as you read.
- In terminals with the Kitty graphics protocol (Kitty, Ghostty), hon has the terminal drop
  each page once you leave it. The terminal used to keep them all, about 7 MB a page.

### hon-gui

- hon-gui updates itself. When a new version is out, a button in the sidebar and under
  Settings → About installs it, and a restart starts it. This works in the release downloads
  and the Homebrew cask, from this version on. A switch under Settings → About turns off the
  look for new versions when hon starts.
- `hon-gui --version` prints the version.
- Discover has a tab for each source with lists of its own, such as popular and latest. A
  list loads more as you scroll, and picking a series opens it on that source. Its cover in
  the list is kept, and shows wherever AniList has none for it.
- Categories for the library: make, rename, reorder and delete your own, and put a series in
  as many as you like, from its page or with a right click in the library. Each shows as a
  tab under All, Reading and Downloaded. Your library stays as it is until you make one.
- "Add to library" asks for a series' categories once you have any, or puts it where "New
  series go to" says.
- Icons sit in the middle of their buttons. They were drawn too far left, most visibly the
  arrow on Back and the play buttons.

## 0.2.2

### hon-gui

- hon-gui is now drawn with gpui, the toolkit Zed is built on, instead of iced. Scrolling
  a strip holds 120 fps on a 120 Hz display where iced dropped frames, and reading takes
  less memory. Building it from source needs the latest stable Rust, and on macOS Xcode's
  Metal shader compiler.
- Long lists (chapters, library, updates, history, downloads) only draw the rows on screen,
  and each has a scrollbar you can drag.
- hon-gui uses far less memory. On a Retina Mac with 110 series in the library, Home went
  from 318 MB to 125 MB, the library from 466 MB to 113 MB, and reading a strip of large
  pages from 535 MB to 248 MB.
- Scrolling through a strip takes about a fifth less CPU.
- A reading tab you aren't looking at lets go of its pages and loads them again when you
  come back to it.
- Pages read from an online source wait in a temp folder, not in memory. The folder goes
  when you leave the chapter, and a start clears what a quit left behind.
- Local chapters in a .cbz or a folder are read a page at a time, not whole.
- Pages are drawn for the display's own scale, so a 1x display gets pages a quarter the
  size in memory.

## 0.2.1

### Fixed

- With OpenComic installed both as a Flatpak and natively, hon follows the progress of the
  install that `viewer` launches. It used to read the other install's progress and could
  stop keeping the next chapters downloaded.

### hon-gui

hon-gui is in the release downloads now: `hon-gui-macos.zip` holds `hon.app` for Apple
silicon and Intel, and there are builds for Linux (x86_64 and aarch64, glibc 2.35 or newer)
and Windows (x86_64). On macOS, `brew install --cask OseSem/tap/hon-gui` installs it too.
The app isn't notarized, so the zip needs one Open Anyway click the first time; the
[install notes](https://github.com/OseSem/hon/tree/main/crates/hon-gui#macos) explain it. The Linux and Windows builds are new, so
please report what goes wrong there.

- Download chapters from a series page: one at a time, the next 1, 5 or 10 unread, or all
  of them. A Downloads screen shows what's running and lets you stop or retry.
- An Updates screen lists new chapters in your library by day, and library covers show
  unread counts. hon-gui checks for new chapters when it starts, at most once an hour, and
  you can turn that off.
- Reading carries on from the end of a chapter into the next one, in the strip and in page
  mode. Settings → Reading turns it off.
- The mouse's back and forward buttons go back and forward.
- A setting stops a click on the page from hiding and showing the bars.

#### Fixed

- Coming back to a reading tab keeps your chapter and spot.
- A click on the page in the strip no longer jumps to the top.
- Search boxes keep focus as their clear button appears or disappears.

## 0.2.0

### Sources moved to plugin repos (breaking)

hon no longer has sources built in. Each source is now a signed Lua plugin, and other
people publish them in source repos. After upgrading, `hon search` finds nothing until you
add a repo and install its sources:

```sh
hon repo add <url>
hon source list
hon source install <id>
```

hon says so when no source is installed. Your reading progress and downloads stay as they
were. [docs/plugins.md](docs/plugins.md) explains how to write a source or publish a repo.

### New

- AniList sync: `hon login anilist`, then hon and AniList keep the same chapter count.
  Mihon reads that count too, so you can read on your phone and carry on in hon.
- hon reads comics you already have: CBZ, ZIP, PDF and image folders, plus CBR, CB7 and
  CBT through `bsdtar`. List their folders under `library` in the config.
- `reader = "viewer"` opens chapters in your own viewer. With OpenComic, hon follows along
  as you read and keeps the next chapters downloaded.
- Title suggestions as you type a search.
- hon-gui, a desktop app built on the same library. It isn't in the release downloads
  yet: build it with `cargo install --locked --path crates/hon-gui`, or as a macOS app
  with `packaging/macos/bundle.sh`.

### Fixed

- Webtoon strips fit the terminal's width, and the arrow keys don't skip most of a strip.
- Titles from different sources are grouped even when their Unicode is written differently.
- Chapter numbers like `1e3`, `+5` and `.5` are rejected.
- `--source` picks between two series with the same title.
- A failing source shows as unavailable instead of disappearing from the results.
- `hon download --format cbz` downloads even when the chapter is already there as a PDF.
- A title too long for the file system, such as a long Japanese one, is shortened.
- Image PDFs made by other tools open, not only hon's own, and a page with no image (a
  credits page) is skipped instead of failing the chapter.
- An empty `HON_HOME` counts as unset, and `download_dir = "~"` means your home folder.
- A source update can't install an older version of a source than the one you have.
