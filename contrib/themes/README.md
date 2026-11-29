# Themes for hon-gui

hon-gui can take its colours from your desktop: pick one in Settings → Appearance. Omarchy,
KDE Plasma, pywal (and wallust or hellwal writing pywal's `colors.json`) and base16 schemes
are read where they are, and change in hon as soon as they change on disk. "Match the
system" follows Omarchy or KDE when they're there, and otherwise the desktop's light or
dark mode and accent colour.

Anything else can write `theme.toml` beside hon's `config.toml` (`~/.config/hon` on Linux,
`~/Library/Application Support/hon` on macOS) and pick "theme.toml":

```toml
background = "#1a1b26"
text = "#c0caf5"
accent = "#7aa2f7"
# optional: mode = "light" | "dark", deep, surface, raised, line, muted, faint,
# on_accent, danger, success, name
```

hon works out what's left out from those three, and moves any colour that wouldn't read on
the background until it does. An Omarchy `colors.toml` copied in reads too.

- matugen: [matugen.toml](matugen.toml)
- wallust: [wallust.toml](wallust.toml)
- tinty and other base16 tools: pick the scheme's `.yaml` under "base16 scheme"
- Stylix (Home Manager):

  ```nix
  xdg.configFile."hon/theme.toml".text = with config.lib.stylix.colors.withHashtag; ''
    name = "Stylix"
    background = "${base00}"
    surface = "${base01}"
    raised = "${base02}"
    faint = "${base03}"
    muted = "${base04}"
    text = "${base05}"
    danger = "${base08}"
    success = "${base0B}"
    accent = "${base0D}"
  '';
  ```
