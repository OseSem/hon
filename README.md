# hon

[![Release](https://img.shields.io/github/v/release/OseSem/hon)](https://github.com/OseSem/hon/releases/latest)
[![crates.io](https://img.shields.io/crates/v/hon)](https://crates.io/crates/hon)
[![CI](https://github.com/OseSem/hon/actions/workflows/ci.yml/badge.svg)](https://github.com/OseSem/hon/actions/workflows/ci.yml)
[![License: GPL-3.0](https://img.shields.io/github/license/OseSem/hon)](LICENSE)

hon reads manga in your terminal. It searches every [source](#sources) you install, shows
which source has the most chapters, and opens pages right in the terminal or downloads
them as PDF, CBZ or plain images for your own viewer. It remembers which chapters you've
read and where you stopped. It's a single binary with no runtime dependencies, and works
without a config file.

## Why hon?

- **Nothing extra to install.** One small binary: no Java, no Python, no config file.
  Sources are small Lua plugins that hon runs itself.
- **Read where you are.** Pages show right in your terminal, or open as PDF/CBZ in your
  own viewer.
- **Picks up where you left off.** It saves your page, and a chapter you've read counts as
  read on every source.

## Install

| Platform | Command |
| --- | --- |
| macOS (Homebrew) | `brew tap OseSem/tap` then `brew install hon` |
| Arch Linux (AUR) | coming soon (`hon-bin`) |
| Windows (Scoop) | `scoop bucket add osesem https://github.com/OseSem/scoop-bucket` then `scoop install hon` |
| macOS, Linux (script) | `curl --proto '=https' --tlsv1.2 -LsSf https://github.com/OseSem/hon/releases/latest/download/hon-installer.sh \| sh` |
| Windows (script) | `powershell -ExecutionPolicy Bypass -c "irm https://github.com/OseSem/hon/releases/latest/download/hon-installer.ps1 \| iex"` |
| Anywhere with Rust | `cargo install hon --locked` |

Building with `cargo install` compiles the bundled SQLite and the TLS library's
cryptography (aws-lc-sys) from C. You need a C compiler, plus
[NASM](https://www.nasm.us/) on x86_64 Windows.

Prebuilt archives for macOS (Apple silicon and Intel), Linux (x86_64 and aarch64, static
musl) and Windows (x86_64) are on the [releases page](https://github.com/OseSem/hon/releases).
Each one has the man page as `hon.1`. The AUR package (once published) installs it for `man hon`; elsewhere,
copy it into a `man1` directory on your `MANPATH`.

## Usage

```sh
hon                                   # search, browse and read in the terminal
hon search "solo leveling"            # print every source's matches
hon download "solo leveling" 1-10     # download chapters 1 to 10
hon download "solo leveling" 45-      # chapter 45 up to the latest
hon download "solo leveling" 1-10,15,20.5 --format cbz
hon read "solo leveling"              # pick up where you left off
hon read "solo leveling" 12           # read chapter 12
```

`download` and `read` need a title that matches one series exactly, or a query with only
one result. Otherwise they list the candidates and exit with an error; copy the full title
from that list. Without `--source`, hon uses the source with the newest chapter. If some
chapters you asked for aren't on that source but are on another, `download` asks before
fetching them from there (or prints the command to do it when not run in a terminal).

Downloads go to `<download_dir>/<Title>/<Title> - Ch <N>.pdf` (or `.cbz`, or a folder of
images).

Run `hon --help`, `hon <command> --help` or `man hon` for every option.

### Keys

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
| Enter | read in the terminal |
| o | open in your viewer (downloads first if needed) |
| d | download |
| m | mark read or unread |
| s | switch source |
| t | pick the series' AniList entry (when logged in) |
| Esc | back to search |

**Reader**

| Key | Action |
| --- | --- |
| → l Space PgDn | next page (scrolls down a page taller than the screen first) |
| ← h PgUp | previous page (scrolls back up first) |
| ↑ ↓ | scroll |
| f | fit to height or width (long strips start fitted to width) |
| o | open the chapter in your viewer |
| r | retry a page that failed to load |
| q Esc | back to the chapter list |

At the end of a chapter: Enter reads the next one, ← or h goes back to the last page, l or
Esc returns to the chapter list, and q quits. When the next chapter is only on another
source, hon asks first: y reads it there, n goes back to the chapter list.

### Image quality

hon draws pages with the terminal's graphics protocol when it has one, which gives sharp
images in:

- Kitty
- Ghostty
- WezTerm
- iTerm2
- terminals with Sixel support (for example foot, Konsole, Windows Terminal 1.22+, xterm
  started with `-ti vt340`)

Every other terminal gets half-block characters: readable for a quick look, but too coarse
for small text. Press `o` to open the chapter in your viewer instead.

## Configuration

hon runs without a config file. To change the defaults, create `config.toml` in:

| OS | Path |
| --- | --- |
| Linux | `~/.config/hon/config.toml` (or `$XDG_CONFIG_HOME/hon/config.toml`) |
| macOS | `~/Library/Application Support/hon/config.toml` |
| Windows | `%APPDATA%\hon\config.toml` |

It takes six keys, all optional:

| Key | Default | Meaning |
| --- | --- | --- |
| `format` | `"pdf"` | Download format: `"pdf"`, `"cbz"` or `"images"` |
| `viewer` | the OS default app | Command that opens a downloaded chapter; the chapter's path is added as the last argument |
| `reader` | `"terminal"` | What Enter on a chapter and `hon read` use: `"terminal"` for hon's reader, `"viewer"` to download the chapter in `format` and open it in `viewer` |
| `download_dir` | `hon` in your Downloads folder | Where chapters are saved; `~/` expands to your home directory |
| `library` | `[]` | Folders of comics and manga you already have, read as the Local source; see [Comics on disk](#comics-on-disk) |
| `suggestions` | `true` | Suggest titles from [AniList](https://anilist.co) and MangaDex while you type a search; `false` keeps what you type on your machine until you press Enter |

```toml
format = "cbz"
viewer = "open -a YACReader"
reader = "viewer"
download_dir = "~/manga"
library = ["~/Comics"]
```

With `reader = "viewer"`, opening a chapter marks it read, since hon can't follow your pages
in another app; `m` unmarks it. `hon read` opens the chapter and exits, so it also works
without a terminal. OpenComic is the exception; see below.

`viewer` is split into arguments the way a shell would, so on Windows, quote a path that
has backslashes or spaces. Without quotes the backslashes are dropped. A TOML literal string
(single quotes) holding a double-quoted path keeps it readable:

```toml
viewer = '"C:\Program Files\SumatraPDF\SumatraPDF.exe"'
```

### Comics on disk

hon reads what's already on your disk as one more source, Local. It looks in the `library`
folders and in `download_dir`, so chapters you downloaded count too. In a library folder:

- each folder is a series, and each comic file or folder of images in it is a chapter
- a comic file on its own is a one-shot
- series can sit up to three folders deep, like `Comics/Publisher/Series/Ch 1.cbz`
- a `cover.jpg` (or `folder.jpg`, `poster.jpg`) in a series folder is its cover in hon-gui

Chapter numbers come from file names: `Series - Ch 12`, `c012`, `Chapter 10.5`, `#7`,
`Vol 3` or a bare `012`. If a name has no number, or two names share one, the chapters
are numbered in name order instead.

hon reads `.cbz`, `.zip` and `.pdf` files and folders of images itself. For `.cbr`, `.cb7`
and `.cbt` it runs `bsdtar`, which macOS and Windows 10 and later include. On Linux,
install `libarchive-tools` (Debian, Ubuntu) or `libarchive` (Arch).

Local series show up in search next to the other sources, and the page you stop on is
saved like any other. A Local series with the same title as one on a source shares its
progress. `hon download` never downloads from Local.

### hon-gui

hon-gui is hon's desktop app, still in development in [crates/hon-gui](crates/hon-gui).
Set it as the viewer, and `hon read` and Enter in the chapter list open the chapter in
hon-gui from its source, without downloading it first:

```toml
viewer = "hon-gui"
reader = "viewer"
```

hon-gui saves progress to the same database, so hon doesn't mark the chapter read when it
opens.

### OpenComic

When `viewer` runs [OpenComic](https://github.com/ollm/OpenComic) (any command containing
`opencomic`, such as `flatpak run app.opencomic.OpenComic`), you can read a series straight
through without going back to hon:

```toml
format = "cbz"
viewer = "flatpak run app.opencomic.OpenComic"
reader = "viewer"
```

- hon opens the chapter along with its series folder, since OpenComic only moves on to
  the next chapter when the chapter was opened from its folder. OpenComic 1.6.5 and older
  can't be told both, so there hon opens the series folder and you click the chapter once.
- The next chapter is downloaded before OpenComic opens. OpenComic picks the next chapter
  when a chapter opens, so a file that appears later isn't seen until you open another one.
- `hon read` stays running and watches OpenComic's `readingProgress.json`. It keeps the next
  two chapters downloaded, marks a chapter read once you reach its last page, and remembers
  the page you stopped on. Stop it with Ctrl-C.
- The chapter list does the same once you open a chapter from it, for as long as hon is open.
- hon reads OpenComic's progress whenever it loads the series, so `hon read "title"` resumes
  where you left off in OpenComic, even if hon wasn't running.
- Downloading ahead uses the source you're reading from. If the next chapter is only on
  another source, hon says so and stops there.
- OpenComic's default sort puts `Ch 9.5` before `Ch 9`. If a series has half chapters, hon
  suggests switching OpenComic's sort to "Numeric".

Reading progress is kept in `hon.db` in the data directory (`~/.local/share/hon` on Linux,
the same folder as the config file on macOS and Windows). Setting `HON_HOME` puts the
config file, database and downloads under that one directory instead.

## AniList

Log in to AniList and hon keeps your reading progress there, so another app on the same
account (Mihon on your phone, for example) and hon pick up where the other left off.

```sh
hon login anilist                # approve hon on AniList and paste the token it shows
hon track "solo leveling"        # pick, change or drop a series' AniList entry
hon logout anilist
```

- The first time you open a series while logged in, hon asks which AniList entry it is. Pick
  one, or choose not to track it; `t` on the chapter list or `hon track` changes that later.
- Reading a chapter raises the entry's progress on AniList. hon never lowers it. AniList
  counts whole chapters, so 10.5 counts as 10.
- Opening a series takes in AniList's progress when it's ahead of hon's, marking the chapters
  up to it read.
- Offline, progress waits in hon's database and goes out the next time hon runs.
- Mihon shows the new number on its tracking sheet, but marks its own chapters read only for
  self-hosted trackers, not for AniList.

The login lasts a year and is saved next to `hon.db`, readable only by you.

## Sources

hon ships with no sources. Sources are Lua plugins that come from source repos: add a repo,
then install the sources you want from it.

```sh
hon repo add <url>              # an https:// URL or a local folder
hon repo add --git <clone-url>  # a repo git can clone, private ones included
hon source list                 # what the added repos offer
hon source install <id>
hon source update               # refresh the repos and install newer versions
```

hon checks each repo's signature and every file's hash before it runs a source. Plugins run
in a sandbox: they can't read or write files or run commands, and they reach the network only
through hon. Your library and reading history don't depend on which sources are installed;
a saved page position comes back once a source with the same id is installed again.

To write a source or publish a repo, see [docs/plugins.md](docs/plugins.md).

## Future work

- Following series, with notifications for new chapters and a start screen that shows
  unread counts
- Languages other than English
- Filling gaps in one source's chapters from other sources automatically

## Contributing

Bug reports and pull requests are welcome. See [CONTRIBUTING.md](CONTRIBUTING.md). Sources
live in source repos, not in hon; [docs/plugins.md](docs/plugins.md) explains how to write
one.

## License

[GPL-3.0-only](LICENSE)
