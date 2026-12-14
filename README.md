# rex-attach

A Unix terminal client for a local Rex server.
Browse sessions, tabs, and blocks with a live preview, or attach directly to a
block and use it from your terminal. This also works over SSH when run on the
machine hosting Rex.

## Demo
[recording.webm](https://github.com/user-attachments/assets/c1e79784-9ac1-4e3a-a7b0-5701e2a2edf7)

## Install a release

Download an archive from the repository's GitHub Releases page for your platform:

| Platform | Archive target |
| --- | --- |
| Linux x86_64 | `x86_64-unknown-linux-musl` |
| Linux ARM64 | `aarch64-unknown-linux-musl` |
| macOS Apple Silicon | `aarch64-apple-darwin` |

Each archive includes `rex-attach`, documentation, and an example configuration.
Verify the accompanying `.sha256` file with `sha256sum -c` on Linux or
`shasum -a 256 -c` on macOS, extract the archive, and put `rex-attach` on your
`PATH`. Linux binaries are static; Nix is not required to run release binaries.
Graphical previews need an installed monospace font or `--preview-font`.

## Build

With [Nix](https://nixos.org/):

```sh
nix build .#rex-attach
./result/bin/rex-attach --help
```

The flake exports `packages.<system>.rex-attach` and `packages.<system>.default`.
The package fetches pinned Cargo, Ghostty, and Zig dependencies separately so
compilation and tests run without network access in the Nix build sandbox.

For development:

```sh
nix develop
cargo build --release --locked
```

The binary is `target/release/rex-attach`; put it on your `PATH` for the examples
below. Without Nix, install Rust 1.96+, a C toolchain, pkg-config, and Zig 0.17.x,
then run the same Cargo command. The first native build downloads pinned Ghostty
sources and dependencies, so it needs network access. See
[THIRD_PARTY.md](THIRD_PARTY.md) for native dependency details.

### Install on NixOS

Add the flake as an input and include its package in your configuration. For
example, in your system's `flake.nix`:

```nix
{
  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
  inputs.rex-attach.url = "github:nivox/rex-attach";

  outputs = { nixpkgs, rex-attach, ... }: {
    nixosConfigurations.my-host = nixpkgs.lib.nixosSystem {
      system = "x86_64-linux"; # Or aarch64-linux.
      modules = [
        ./configuration.nix
        ({ pkgs, ... }: {
          environment.systemPackages = [
            rex-attach.packages.${pkgs.stdenv.hostPlatform.system}.rex-attach
          ];
        })
      ];
    };
  };
}
```

Graphical previews use your system's monospace fonts. Configure
`fonts.packages = [ pkgs.dejavu_fonts ];` if you need one, or select an existing
font with `--preview-font`.

See [RELEASE.md](RELEASE.md) for release builds, versioning, and publishing.

## Use

Start a Rex server, then connect using automatic socket discovery:

```sh
rex-attach
```

To choose a particular server, supply a socket accessible to your account:

```sh
rex-attach --socket /path/to/rex.sock
```

The browser shows **Sessions → Tabs → Blocks**. Use arrows or `hjkl` to navigate
and Enter to select or attach. Tabs with one block skip the blocks column.
Press `?` for shortcuts, `p` to toggle information and preview, or `q`/Esc to exit.
Use `c`, `r`, and `x` to create, rename, or close the focused entry; closing
requires confirmation.

To browse one session or attach directly:

```sh
rex-attach --socket /path/to/rex.sock --session work
rex-attach --socket /path/to/rex.sock --session work --block shell
```

Targets accept labels, full IDs, or hexadecimal ID suffixes (4–32 digits).
Blocks are resolved within the selected session; ambiguous matches report
candidates.

While attached, press **Ctrl-B**, release it, then:

| Key | Action |
| --- | --- |
| `d` | Detach to the browser, leaving the block running |
| `Ctrl-B` | Send a literal Ctrl-B |
| `?` | Show configured shortcuts |
| `"` / `%` | Split below / right and attach the new block |
| `o` | Cycle blocks in the tab |
| `c` | Create a tab |
| `n` / `p` | Next / previous tab |

**Attachment takes ownership and resizes the block to your terminal.** Other
clients see that shared size. When your terminal regains focus after another
client (such as the Rex app) took the block, rex-attach takes it back and
reapplies your terminal's size; this needs a terminal that supports focus
reporting. Browser previews and text captures are read-only;
they leave ownership, size, and focus unchanged. To print the initial screen:

```sh
rex-attach --socket /path/to/rex.sock --session work --block shell --capture
```

Interactive attachment applies your terminal's reported colors to the shared Rex
block by default. The terminal must report both its default foreground and
background. Rex uses its built-in colors for any cursor color or palette entries
the terminal doesn't report.

Mouse clicks select browser rows; double-click chooses a row, and the wheel
navigates the column under the pointer or scrolls shortcut help. Attached programs
receive mouse input when they request it. Otherwise, the wheel scrolls local
terminal history; typing returns to the live viewport. Alternate-screen programs
receive arrow-key scrolling only when they enable alternate-scroll mode. Use your
outer terminal's mouse-selection override (commonly Shift) for text selection.

Static Kitty images appear in attached terminals and browser image previews.
Attached images use native Kitty placements in a directly connected terminal;
`--images auto` detects support, `--images kitty` forces it, and `--images off`
keeps text only. Attached images are disabled under tmux; browser image previews
retain their existing tmux support. PNG, RGB/RGBA, compressed/chunked uploads,
cropping, layers, Unicode placeholders, and relative placements are supported.
Rex must send inline pixels for live file/shared-memory images; rex-attach never
opens the server's image paths. The graphics smoke test verifies file-image
normalization on the local Rex server.

This is an early client: animation playback, Sixel/iTerm2 images, scrollback
search, and automatic reconnect are unavailable. Keyboard protocols are forwarded rather
than translated. Interactive mode requires a terminal (`TERM=dumb` is unsupported).
Run `rex-attach --help` for all options.

## Configuration

No config file is required. At startup, the client looks for
`rex-attach/config.json` under `$XDG_CONFIG_DIR`, then `$XDG_CONFIG_HOME`, then
`~/.config`, using the first nonempty base directory.

### Server socket

The server is selected in this order:

1. `--socket PATH` uses that Unix socket directly.
2. A nonempty `REX_SERVER` uses an absolute socket path or a `unix:///path`
   address. Percent escapes in Unix addresses are decoded. Rex sets this variable
   inside its terminals. Host labels and network addresses are unsupported;
   override them with `--socket PATH`.
3. Otherwise, the client probes these paths, skipping duplicate paths and symlink
   aliases:

   | Source | Socket path |
   | --- | --- |
   | Nonempty `REX_RUNTIME_DIR` | `$REX_RUNTIME_DIR/server.sock` |
   | Nonempty `XDG_RUNTIME_DIR` | `$XDG_RUNTIME_DIR/rex/server.sock` |
   | Linux user runtime fallback | `/run/user/<effective-uid>/rex/server.sock` |
   | State fallback | `$XDG_STATE_HOME/rex/run/server.sock`, or `~/.local/state/rex/run/server.sock` when `XDG_STATE_HOME` is unset or empty |
   | Shared server | `/run/rex/server.sock` |

Automatic discovery checks every candidate with a Rex control handshake, allowing
up to two seconds per candidate. Exactly one server must respond successfully;
if none or several do, the error asks you to specify `--socket PATH`. Failed
explicit selections (`--socket` or `REX_SERVER`) report an error without falling
back to another server. Discovery does not attach to sessions, claim ownership,
or resize blocks.

The same paths apply on NixOS: the Rex executable may live in the Nix store, but
personal sockets normally live under `/run/user/<uid>/rex`, and the shared service
defaults to `/run/rex/server.sock`. Custom service socket paths need `--socket`
or `REX_SERVER`. The Rex CLI is not required or invoked, and rex-attach does not
launch a server itself. Connecting to a socket managed by systemd can activate
its service.

### Theme inheritance

While attached, clipboard writes (OSC 52, as used by vim and tmux), the block's
window title (OSC 0/2), bell (BEL), working directory (OSC 7), and hyperlinks
(OSC 8, default ANSI renderer only) are forwarded to the outer terminal. Because
`rex-attach` enables mouse reporting while attached, outer terminals (such as
Ghostty) require holding their mouse-reporting override modifier (e.g. `Shift` /
`Ctrl+Shift`) to hover or open hyperlinks. Set
`"clipboard": false` or `"title": false` in `config.json` to disable clipboard
or title forwarding. The outer title is saved on start and restored when leaving
an attachment or exiting (XTWINOPS 22/23, ignored by terminals without support).
Clipboard reads are not supported, and preview and capture never forward events.

Set `"inherit_theme": false` in `config.json` to keep the Rex block's theme on
attach. The default is `true`. Use `--inherit-theme` or `--no-inherit-theme` to
override the setting for one invocation.

### Shortcuts and previews

[config.example.json](config.example.json) lists the defaults. Override individual
keys in `shortcuts.browser` or `shortcuts.terminal`; use `null` to disable a
binding. `>` separates successive chords and `+` joins modifiers. For example:

```json
{
  "preview_layout": "row",
  "shortcuts": {
    "terminal": {
      "ctrl+b>d": null,
      "ctrl+a>d": "client.detach"
    }
  }
}
```

Previews default to Kitty graphics when supported, with a text fallback. Use
`--preview text` for text, or `--preview kitty` to force graphics; image previews
require Kitty Unicode placements and an installed monospace font. Select a font
with `--preview-font /path/font.ttf` or `REX_ATTACH_PREVIEW_FONT`.
The default `row` layout places information and preview below navigation.
Set `preview_layout` to `column` for a pane on the right.
`--preview-layout row|column` overrides the configured layout.

For implementation and validation details, see [DESIGN.md](DESIGN.md).
