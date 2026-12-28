<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images/hon-dark.svg">
    <img src="docs/images/hon-light.svg" alt="hon" height="72">
  </picture>
</p>

<h3 align="center">Read manga and light novels in your terminal or on your desktop</h3>

<p align="center">
  <a href="crates/hon">Terminal app</a> ·
  <a href="crates/hon-gui">Desktop app</a> ·
  <a href="docs/plugins.md">Writing sources</a> ·
  <a href="https://github.com/OseSem/hon/releases">Releases</a>
</p>

![hon-gui's home screen, continuing Pepper&Carrot chapter 4](docs/images/desktop-home.jpg)

hon searches every source you've installed at once, shows which one has the newest chapter
and remembers the page you stopped on. It comes as two apps that share one library: `hon`
runs in the terminal, and `hon-gui` is a desktop reader. Start a chapter in one and finish it
in the other.

## Install

<p align="center">
  <a href="crates/hon#install"><img src="docs/images/install-terminal.svg" alt="Terminal: hon for macOS, Linux and Windows" height="76"></a>
  &nbsp;
  <a href="crates/hon-gui#install"><img src="docs/images/install-desktop.svg" alt="Desktop: hon-gui for Mac, Linux and Windows" height="76"></a>
</p>

The terminal app is one binary on Homebrew, Scoop, crates.io and the releases page. The
desktop app is a Homebrew cask and on the releases page.

## What it does

- Searches all your sources at the same time, and a chapter you've read counts as read on
  every one of them.
- Browses a source's own lists on the desktop, such as popular and latest, when the source
  has them.
- Reads in the terminal, with sharp pages in Kitty, Ghostty, WezTerm, iTerm2 and Sixel
  terminals.
- Reads on the desktop as a long strip or page by page, two pages side by side, right to
  left, with zoom, a magnifying glass and bookmarks.
- Reads the comics already on your disk: CBZ, ZIP, PDF and image folders, plus CBR, CB7
  and CBT through `bsdtar`.
- Reads light novels as text, from your EPUB files and from novel sources, with your font,
  size and paper colour. The desktop app can also read them aloud.
- Downloads chapters as PDF, CBZ or images for any other reader, and novels as EPUB.
- Keeps your progress in step with AniList, so Mihon on your phone carries on where hon
  stopped.
- Backs up your library, progress and settings to one file, and restores it on another
  computer.
- Hands chapters to OpenComic and follows your progress there.

<p>
  <img src="docs/images/terminal-reader.webp" alt="hon reading in Ghostty" width="44%">
  <img src="docs/images/desktop-reader.jpg" alt="Two pages side by side in hon-gui" width="54%">
</p>

## Sources

hon ships with no sources. A source is a small Lua plugin that you install from a source
repo, which other people publish and maintain. hon checks each repo's signature and every
file's hash, and plugins run in a sandbox with no file access and no commands.

```sh
hon repo add <url>
hon source list
hon source install <id>
```

[docs/plugins.md](docs/plugins.md) explains how to write a source and publish a repo.

## Contributing

Bug reports and pull requests are welcome. [CONTRIBUTING.md](CONTRIBUTING.md) covers
building, tests and where code goes.

## License

hon is [GPL-3.0-only](LICENSE). The screenshots show
[Pepper&Carrot](https://www.peppercarrot.com) by David Revoy, licensed
[CC BY 4.0](https://creativecommons.org/licenses/by/4.0/).
