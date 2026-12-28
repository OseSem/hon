<h1 align="center">hon for the terminal</h1>

<p align="center">
  Search, read and download manga and light novels without leaving the shell.
</p>

<p align="center">
  <a href="#install">Install</a> ·
  <a href="#usage">Usage</a> ·
  <a href="#keys">Keys</a> ·
  <a href="#configuration">Configuration</a> ·
  <a href="#anilist">AniList</a> ·
  <a href="#backup">Backup</a> ·
  <a href="#sources">Sources</a>
</p>

![hon reading a Pepper&Carrot episode in Ghostty](../../docs/images/terminal-reader.webp)

`hon` is one binary. There's no Java or Python to install and no config file to write
before it works. Type a title and it searches every source you've installed at once, then
tells you which one has the newest chapter. Pages show in the terminal, or go to PDF, CBZ
or a folder of images for the reader you already use. It remembers the page you stopped on,
and a chapter you've read counts as read on every source.

The [desktop app](../hon-gui) uses the same library, so a chapter started here carries on
there.

## Install

| Platform | Command |
| --- | --- |
| macOS (Homebrew) | `brew install OseSem/tap/hon` |
| Windows (Scoop) | `scoop bucket add osesem https://github.com/OseSem/scoop-bucket` then `scoop install hon` |
| macOS, Linux | `curl --proto '=https' --tlsv1.2 -LsSf https://github.com/OseSem/hon/releases/latest/download/hon-installer.sh \| sh` |
| Windows | `powershell -ExecutionPolicy Bypass -c "irm https://github.com/OseSem/hon/releases/latest/download/hon-installer.ps1 \| iex"` |
| Arch Linux | `hon-bin` on the AUR, coming soon |
| Anywhere with Rust | `cargo install hon --locked` |

The [releases page](https://github.com/OseSem/hon/releases) has archives for macOS (Apple
silicon and Intel), Linux (x86_64 and aarch64, static musl) and Windows (x86_64). Each one
carries the man page as `hon.1`. Copy it into a `man1` folder on your `MANPATH` to get
`man hon`.

`cargo install` compiles SQLite and the TLS library's cryptography (aws-lc-sys) from C, so
it needs a C compiler. On x86_64 Windows it also needs [NASM](https://www.nasm.us/).

Then add a source repo, since hon comes with none. See [Sources](#sources).

## Usage

```sh
hon                                   # search, browse and read
hon search "solo leveling"            # print every source's matches
hon read "solo leveling"              # carry on where you stopped
hon read "solo leveling" 12           # read chapter 12
hon download "solo leveling" 1-10     # chapters 1 to 10
hon download "solo leveling" 45-      # chapter 45 up to the latest
hon download "solo leveling" 1-10,15,20.5 --format cbz
```

`read` and `download` need a title that matches one series exactly, or a search with one
result. Otherwise they print the candidates and stop, and you copy the full title from
there. Without `--source`, hon picks the source with the newest chapter. When some chapters
you asked for are missing there but exist on another source, `download` asks before
fetching them from that one. Outside a terminal it prints the command instead.

Chapters land in `<download_dir>/<Title>/<Title> - Ch <N>.pdf`, or `.cbz`, or a folder of
images.

### Light novels

```sh
hon read "overlord" 3:7               # volume 3, chapter 7
hon download "overlord" v3            # a whole volume; v1-4 takes four
hon export "overlord" v3              # volume 3 as one EPUB
hon export "overlord" -o overlord.epub
```

A novel shows as text, from a novel source or from the EPUB files in your `library`
folders. Its chapters download as one EPUB each, whatever `format` says, and `export` joins
them into one book. `export` takes the chapters you have on disk from there and fetches the
rest, and it never overwrites a file.

A novel and a manga can share a title. When they do, `--novel` picks the novel for `read`
and `download`.

`hon --help`, `hon <command> --help` and `man hon` list every option.

## Keys

Ctrl-C quits from any screen.

**Search**

| Key | Action |
| --- | --- |
| type, then Enter | search |
| ↑ ↓ while typing | pick a suggested title (Enter searches it) |
| Tab while typing | complete the picked or first suggestion |
| Esc | stop typing |
| ↑ ↓ | move |
| Tab | pick which source to open |
| Enter | open the chapter list |
| / | new search |
| q | quit |

**Chapter list**

| Key | Action |
| --- | --- |
| ↑ ↓, PgUp PgDn, Home End | move |
| Enter | read |
| o | open in your viewer, downloading first if needed |
| d | download |
| m | mark read or unread |
| s | switch source |
| t | pick the series' AniList entry (when logged in) |
| Esc | back to search; after `hon read`, Esc or q quits |

**Reader**

| Key | Action |
| --- | --- |
| → l Space PgDn | next page, after scrolling to the bottom of a tall one |
| ← h PgUp | previous page, after scrolling back to the top |
| ↑ ↓ | scroll |
| f | fit to height or width (long strips start at width) |
| o | open the chapter in your viewer |
| r | retry a page that failed to load |
| q Esc | back to the chapter list |

At the end of a chapter, Enter reads the next one, ← or h goes back to the last page, l or
Esc returns to the chapter list, and q quits. If the next chapter is only on another
source, hon asks first. y reads it there and n goes back to the list.

**Reading a novel**

| Key | Action |
| --- | --- |
| ↓ ↑ j k | scroll a line |
| Space PgDn, PgUp b | next or previous screen |
| → l, ← h | next or previous chapter |
| Home End | start or end of the chapter |
| + − | wider or narrower text |
| / | find in the chapter; Enter keeps the matches, n and N step through them |
| t | contents; Enter opens a chapter |
| o | open the chapter in your viewer as an EPUB |
| r | retry a chapter that failed to load |
| q Esc | back to the chapter list |

### Which terminals show sharp pages

hon draws pages with the terminal's graphics protocol. That works in Kitty, Ghostty,
WezTerm, iTerm2, and terminals with Sixel such as foot, Konsole, Windows Terminal 1.22+ and
xterm started with `-ti vt340`.

Every other terminal gets half-block characters. They're fine for a glance and too coarse
for small text, so press `o` to open the chapter in your viewer there.

## Configuration

Everything works without a config file. To change the defaults, create `config.toml` in:

| OS | Path |
| --- | --- |
| Linux | `~/.config/hon/config.toml` (or `$XDG_CONFIG_HOME/hon/config.toml`) |
| macOS | `~/Library/Application Support/hon/config.toml` |
| Windows | `%APPDATA%\hon\config.toml` |

All seven keys are optional:

| Key | Default | What it does |
| --- | --- | --- |
| `format` | `"pdf"` | Download format for manga: `"pdf"`, `"cbz"` or `"images"`. Novels are always EPUB |
| `viewer` | the OS default app | Command that opens a downloaded chapter. hon adds the chapter's path as the last argument |
| `reader` | `"terminal"` | What Enter and `hon read` do. `"terminal"` reads in hon, `"viewer"` downloads the chapter in `format` and opens it in `viewer` |
| `download_dir` | `hon` in your Downloads folder | Where chapters go. `~/` is your home folder |
| `library` | `[]` | Folders of comics and EPUBs you already have. See [Comics on disk](#comics-on-disk) and [Novels on disk](#novels-on-disk) |
| `suggestions` | `true` | Suggest titles from [AniList](https://anilist.co) and MangaDex as you type. `false` sends nothing until you press Enter |
| `text_width` | `76` | How many characters wide a novel's text is |

```toml
format = "cbz"
viewer = "open -a YACReader"
reader = "viewer"
download_dir = "~/manga"
library = ["~/Comics"]
```

hon can't follow your pages in another app, so with `reader = "viewer"` opening a chapter
marks it read, and `m` unmarks it. `hon read` opens the chapter and exits, which means it
also works from scripts. OpenComic and hon-gui are the exceptions, see below.

hon splits `viewer` into arguments the way a shell would. On Windows, quote a path with
backslashes or spaces, or the backslashes get dropped. A TOML literal string (single
quotes) around a double-quoted path keeps it readable:

```toml
viewer = '"C:\Program Files\SumatraPDF\SumatraPDF.exe"'
```

hon keeps your progress in `hon.db` in its data folder, and that of novels in `novels.db`
next to it. That's `~/.local/share/hon` on
Linux, and the config file's folder on macOS and Windows. Set `HON_HOME` to keep the
config, database and downloads all under one folder instead.

### Comics on disk

Comics you already have show up as one more source, called Local. hon looks in the
`library` folders and in `download_dir`, so chapters you downloaded count too. Inside a
library folder:

- each folder is a series, and each comic file or folder of images in it is a chapter
- a comic file on its own is a one-shot
- series can sit up to three folders deep, like `Comics/Publisher/Series/Ch 1.cbz`
- `cover.jpg`, `folder.jpg` or `poster.jpg` in a series folder is its cover in hon-gui

Chapter numbers come from file names like `Series - Ch 12`, `c012`, `Chapter 10.5`, `#7`,
`Vol 3` or a bare `012`. When a name has no number, or two names share one, hon takes the
number from the `ComicInfo.xml` in that file. If that leaves any chapter without a number of
its own, hon numbers them all in name order instead.

hon reads `ComicInfo.xml` from `.cbz` and `.zip` files and from image folders:

- `Number` only fills in for names that don't work, as above. Your reading progress is kept
  by chapter number, so a number in the file name always wins.
- `Title` is the chapter's title, unless the name already gives one, like `Vol 3`.
- `Series` puts back characters a folder name can't hold, so `Re_Zero` shows as `Re:Zero`.
  A series filed under a different title keeps its folder's name, and with it your progress.

A missing, broken or oversized `ComicInfo.xml` changes nothing. The `.cbz` files hon
downloads have one, with the series, chapter number, title and language, so Komga, Kavita
and YACReader show them right. It doesn't state a reading direction, because sources don't
tell hon. Files you downloaded with an older hon stay as they are.

hon reads `.cbz`, `.zip`, `.pdf` and image folders itself. For `.cbr`, `.cb7` and `.cbt` it
runs `bsdtar`, which ships with macOS and with Windows 10 and later. On Linux, install
`libarchive-tools` (Debian, Ubuntu) or `libarchive` (Arch).

Local series show up in search next to the other sources and keep their page like any
other. A Local series with the same title as one on a source shares its progress.
`hon download` never downloads from Local.

### Novels on disk

EPUB files in the same folders show up as light novels. Folders don't matter here: each file
is a volume, and files join a series by the series name and number the book itself gives,
or else by its title or file name, as in `Overlord, Vol. 3` or `Overlord v03`. Chapters come
from the book's own table of contents. Books with DRM can't be opened.

### Reading in hon-gui

Set the [desktop app](../hon-gui) as the viewer and `hon read`, Enter and `o` open the
chapter there straight from its source, with no download first:

```toml
viewer = "hon-gui"
reader = "viewer"
```

hon-gui saves your page to the same database, so hon doesn't mark the chapter read when it
hands it over.

### Reading in OpenComic

When `viewer` runs [OpenComic](https://github.com/ollm/OpenComic) (any command with
`opencomic` in it, such as `flatpak run app.opencomic.OpenComic`), you can read a whole
series in OpenComic without going back to hon:

```toml
format = "cbz"
viewer = "flatpak run app.opencomic.OpenComic"
reader = "viewer"
```

- hon downloads the next chapter before OpenComic opens. OpenComic only looks for the next
  chapter when one opens, so a file that shows up later stays hidden until you open another.
- `hon read` keeps running and watches OpenComic's `readingProgress.json`. It keeps the next
  two chapters downloaded, marks a chapter read when you reach its last page, and saves the
  page you stopped on. Ctrl-C stops it. The chapter list does the same for as long as hon is
  open.
- hon follows the OpenComic that `viewer` starts. A command naming `app.opencomic.OpenComic`
  is the Flatpak, whose progress lives under `~/.var/app`. Anything else (an AppImage,
  Nightly, a package, macOS or Windows) uses OpenComic's folder in the config directory. With
  both installed, hon never reads the other one's progress.
- hon reads OpenComic's progress whenever it loads a series, so `hon read "title"` resumes
  where you left off in OpenComic even if hon wasn't running.
- hon opens the chapter together with its series folder, because OpenComic only moves on
  to the next chapter when it knows the folder. OpenComic 1.6.5 and older can't take both,
  so there hon opens the folder and you click the chapter once.
- Downloading ahead sticks to the source you're reading from. If the next chapter is only on
  another source, hon tells you and stops.
- OpenComic's default sort puts `Ch 9.5` before `Ch 9`. hon suggests switching OpenComic to
  "Numeric" when a series has half chapters.

## AniList

Log in to AniList and hon keeps your progress there. Another app on the same account, like
Mihon on your phone, picks up where hon left off, and the other way round.

```sh
hon login anilist                # approve hon on AniList and paste the token it shows
hon track "solo leveling"        # pick, change or drop a series' AniList entry
hon logout anilist
```

The first time you open a series while logged in, hon asks which AniList entry it is. Pick
one or skip it. `t` on the chapter list or `hon track` changes that later.

Reading a chapter raises the entry's progress on AniList, and hon never lowers it. AniList
counts whole chapters, so 10.5 counts as 10. When AniList is further along than hon, opening
the series marks the chapters up to there read. Offline, the progress waits in `hon.db` and
goes out the next time hon runs.

Mihon shows the new number on its tracking sheet. It only marks its own chapters read for
self-hosted trackers, not for AniList.

The login lasts a year. hon saves it next to `hon.db`, readable only by you.

## Backup

```sh
hon backup                       # hon-backup-2026-12-21.zip in this folder
hon backup ~/Dropbox/hon.zip     # or give it a name; it never overwrites a file
hon restore hon.zip              # add the backup to what's here
hon restore hon.zip --settings   # and take its settings
hon restore hon.zip --replace    # put the backup in place of what's here
```

A backup is a zip of JSON files with your library of manga and novels and its categories,
reading progress, bookmarks, settings, AniList links, and which sources you installed from
which repos, with what you set for each. Your AniList login, your downloads, EPUB files and
cover images stay out. [hon-gui](../hon-gui) reads and writes the same files.

A restore adds to your library. A chapter that's read on either side ends up read, and an
unfinished one keeps the page saved last. Categories with the same name become one, and new
ones go after yours. Your settings stay unless you haven't changed any yet or pass
`--settings`. The same goes for each source's settings, and a source the restore installs
gets the ones in the backup. `--replace` swaps the library, categories, progress, bookmarks,
AniList links and settings for the backup's, and drops progress still waiting to go to
AniList. It leaves your installed sources alone.

- hon checks the whole file first. When it's damaged or a newer hon made it, or when the
  restore fails, your data stays as it was.
- Before each restore hon backs up what you have to `backups/`, next to `hon.db`, and keeps
  the latest five. `hon restore --replace` with one of those takes a restore back.
- Close other hon windows first. hon refuses to restore while one is open, since it would
  save its old settings over the restored ones.
- hon asks before it adds a source repo or takes a `viewer` command from a backup, because
  both run code someone else may have written. It installs sources the way `hon source
  install` does, signature and hashes included. Without a terminal to ask in, it leaves them
  out, `--yes` or not.
- Download, library and theme folders that don't exist on this computer are left out, and hon
  lists them.
- hon-gui fetches covers again. One that only a source has comes back when you next open the
  series from that source's list under Discover.
- Restoring sends nothing to AniList. A restored series goes there once you finish a chapter
  of it.

## Sources

hon has no sources built in. Each source is a Lua plugin from a source repo. Add a repo,
then install the sources you want from it:

```sh
hon repo add <url>              # an https:// URL or a local folder
hon repo add --git <clone-url>  # anything git can clone, private repos too
hon source list                 # what the added repos offer
hon source install <id>
hon source update               # refresh the repos and install newer versions
hon source settings <id>        # what the source lets you set
hon source settings <id> <setting> <value>
```

Before running a source, hon checks the repo's signature and every file's hash. Plugins run
in a sandbox with no file access and no commands, and they reach the network only through
hon. Your library and history don't depend on which sources are installed. Install a
source with the same id again and its saved pages come back. Its settings don't: they stay
through updates, and go when you remove the source.

[docs/plugins.md](../../docs/plugins.md) covers writing a source and publishing a repo.

## License

hon is [GPL-3.0-only](LICENSE). The screenshot shows
[Pepper&Carrot](https://www.peppercarrot.com) by David Revoy, licensed
[CC BY 4.0](https://creativecommons.org/licenses/by/4.0/).
