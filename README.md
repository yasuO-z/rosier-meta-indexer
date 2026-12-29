[![CI](https://github.com/yasuO-z/rosier-meta-indexer/actions/workflows/rust.yml/badge.svg)](https://github.com/yasuO-z/rosier-meta-indexer/actions/workflows/rust.yml)
[![Gitleaks](https://github.com/yasuO-z/rosier-meta-indexer/actions/workflows/gitleaks.yml/badge.svg)](https://github.com/yasuO-z/rosier-meta-indexer/actions/workflows/gitleaks.yml)
[![cargo-deny](https://github.com/yasuO-z/rosier-meta-indexer/actions/workflows/cargo-deny.yml/badge.svg)](https://github.com/yasuO-z/rosier-meta-indexer/actions/workflows/cargo-deny.yml)
[![GitHub downloads](https://img.shields.io/github/downloads/yasuO-z/rosier-meta-indexer/total?label=GitHub%20downloads)](https://github.com/yasuO-z/rosier-meta-indexer/releases)
[![License](https://img.shields.io/github/license/yasuO-z/rosier-meta-indexer)](./LICENSE)


# rosier-meta-indexer

An independent fork of [nao1215/rosier](https://github.com/nao1215/rosier) — a fast viewer for huge folders of pictures, videos, and comics — extended with AI generation metadata indexing, structured search, tagging, NSFW controls, and local model management.

Like upstream rosier, it reads your folders where they are and never moves, renames, or modifies your original files. It runs on Linux, Windows, and macOS, in 11 languages. [Privacy policy / プライバシーポリシー](docs/privacy/index.html)

## Fork Additions (AI Metadata & Model Management)

- **AI Metadata Extraction**: Structured parsing for A1111 / Forge / SD.Next, ComfyUI (API & UI workflows, Animated WebP), NovelAI (including Stealth PNG), InvokeAI, Fooocus, SwarmUI, EasyDiffusion, and video metadata (`libmpv` + optional `ffprobe` fallback), plus full metadata rebuild.
- **Right-Side Inspector Panel**: Collapsible metadata panel in the library browser with prompt copy, tags, quick marks, and ComfyUI node inspection.
- **Advanced Search & Filters**: Structured query syntax (`steps:`, `cfg:`, `sampler:`, `seed:`, `model:`, `model_hash:`, `size:`, `rating:`, `nsfw:`, `tag:`, `-field:` exclusions, `|` OR, ranges, wildcards), detailed filter dialog with ComfyUI node rules (`AND`/`OR`/`NOT` + autocomplete), saved queries, and prompt frequency/similarity explorer.
- **Custom Tags & Batch Operations**: Create/rename/delete tags, filter by multiple tags (`AND`/`OR`), quick-tag in the inspector, and apply batch edits across multi-selected items.
- **NSFW Controls**: Manual and keyword-based automatic NSFW tagging, per-item NSFW blur, and global Hide NSFW filtering.
- **Local Model Management**: Scan local model folders, import ComfyUI `extra_model_paths.yaml` with checkbox selection, compute SHA256/AutoV2 hashes with `model:` search resolution, inspect library model usage, and optional (default OFF) Civitai sync (`civitai.com` with `civitai.red` fallback and image/video still thumbnails).

---

![A tour of rosier: browsing the library, stepping through owl photos and zooming in, a video, reading a comic two pages at a time, four slideshows at once, and picture in picture over the library](docs/images/tour.webp)

Recorded on Linux, at the speed it happened.

## Faster than the viewers you know

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/bench-open-dark.png">
  <img alt="Seconds from launching with a photo to the photo on screen, for a 12 MP JPEG, a 50 MP JPEG and a 12 MP HEIC: rosier 0.11, 0.16, 0.19; nsxiv 0.11, 0.28, 0.63; imv 0.12, 0.28, 0.66; pqiv 0.26, 0.60, 0.76; feh 0.12, 0.40, 0.64; qimgv 0.25, 0.39, cannot open HEIC; qView 0.27, 0.56, 0.77; geeqie 0.38, 0.47, 0.86; Gwenview 0.48, 0.61, 1.33; Loupe 0.51, 0.69, 0.97" src="docs/images/bench-open.png">
</picture>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/bench-folder-dark.png">
  <img alt="Seconds from launching with a folder of 20,000 photos to its first screen of thumbnails, first time and again: rosier 0.23 and 0.14; nsxiv 0.18 and 0.16; pqiv 11.88 and 11.92; feh shows nothing within 180 s; qimgv 0.85 and 0.54; Gwenview 1.80 and 1.81; imv, qView, geeqie and Loupe have no thumbnail grid" src="docs/images/bench-folder.png">
</picture>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/bench-memory-dark.png">
  <img alt="Memory in MB at its peak while opening a 12 MP JPEG, a 50 MP JPEG and a 12 MP HEIC: rosier 289, 253, 330; nsxiv 51, 202, 114; imv 88, 243, 137; pqiv 94, 511, 139; feh 54, 202, 126; qimgv 123, 270, cannot open HEIC; qView 308, 498, 569; geeqie 268, 357, 279; Gwenview 211, 326, 218; Loupe 431, 447, 403" src="docs/images/bench-memory.png">
</picture>

nsxiv opens a 12 MP JPEG just as fast, and shows a new folder 0.05 s sooner.

rosier uses more memory than the lightest viewers because it decodes the next picture ahead of time, whichever way you are going, so that one appears at once. Less memory in the settings turns that off.

### Compared with comic viewers

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/bench-comics-open-dark.png">
  <img alt="Seconds until the first page of a 200-page book shows, as CBZ, CBR, CB7 and PDF: Rosier 0.09, 0.09, 0.09, 0.09; YACReader 0.23, 0.23, 0.23, 0.30; MComix 0.35, 0.35, 0.39, 0.73; OpenComic 0.91, 0.91, 0.97, 1.19" src="docs/images/bench-comics-open.png">
</picture>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/bench-comics-memory-dark.png">
  <img alt="Peak memory in MB while reading the same book, as CBZ, CBR, CB7 and PDF: Rosier 135, 143, 312, 248; YACReader 447, 447, 443, 674; MComix 127, 122, 262, 152; OpenComic 692, 691, 711, 1610" src="docs/images/bench-comics-memory.png">
</picture>

[All the numbers and how they were measured](docs/comic-viewers.md)

<details>
<summary>How this was measured</summary>

| | |
|:--|:--|
| Date | 2026-12-25 |
| Machine | Ubuntu 26.04, AMD Ryzen AI Max+ 395 |
| Screen | Each viewer maximized on 1920 × 1080 |
| Time | From launch until the screen stops changing, median of 10 runs |
| Memory | The most the viewer and the processes it starts held at once (summed PSS), median of 10 runs; the test pictures share one folder |
| Versions | nsxiv 33, imv 5.0.1, pqiv 2.13.3, feh 3.11.2, qimgv 1.0.2, qView 7.1, geeqie 2.6.1, Gwenview 25.12.3, Loupe 50.0 |
| Folders | nsxiv with `-t -r`, pqiv with `--auto-montage-mode`, feh with `-t` (it reads every file before it shows any) |
| Thumbnails on the first screen | rosier about 30, nsxiv 91, pqiv 91, qimgv 50, Gwenview 77 |
| Caches | Each run starts with the viewer's caches empty (first time) or filled by an earlier run (again); the GPU driver's shader cache is kept, as on a desktop |
| Pictures | Made by [scripts/bench/inputs.py](scripts/bench/inputs.py), the same on every run |
| Harness | [scripts/bench](scripts/bench) |

More from the same machine:

| | |
|:--|:--|
| Indexing 200,000 files (files in the OS cache) | 0.23 s |
| Opening that library again | 0.03 s |
| Looking through it for new files, with none | 0.14 s |
| Scrolling 21,000 pictures | 60 fps |
| Four videos at once (4K and 1080p) | 1.3 to 1.8 cores |

</details>

## Features

### Library

| 23,112 photos, in real time | Your whole library, transparency shown |
|:--|:--|
| <img src="docs/images/library-23k.webp" alt="rosier scrolling through 23,112 photos, jumping to the end, resizing the tiles and zooming into a photo" width="400"> | <img src="docs/images/library.jpg" alt="The library sorted by date modified: flowers with transparent backgrounds over a checkerboard, portraits, owls, turtles and the sea" width="400"> |
| Search narrows the tiles as you type | Colors and a menu on sidebar folders |
| <img src="docs/images/search.webp" alt="Typing owl in the search box leaves only the owls, one letter at a time; typing sunset leaves the sunsets, and Esc brings every picture back" width="400"> | <img src="docs/images/folders.webp" alt="A right-click on a sidebar folder opens its menu. Color shows the colors beside it, and the folder takes the one picked. Then the library folder closes and opens with the arrow left of its icon" width="260"> |

### Pictures

| A 4K picture | Zoomed in, pixels stay crisp |
|:--|:--|
| <img src="docs/images/picture-4k.jpg" alt="A 4K illustration of a woman on a street of old Japanese houses under cherry blossoms" width="400"> | <img src="docs/images/picture-4k-zoomed.jpg" alt="The same picture zoomed into her face" width="400"> |
| What the camera recorded | A filmstrip under the pointer |
| <img src="docs/images/info.jpg" alt="A photo of a desert dune with the info panel: Canon EOS 5DS R, 24-105 mm, f/11, 1/50 s, ISO 100" width="400"> | <img src="docs/images/filmstrip.webp" alt="Over a photo, the thumbnails around it grow under the pointer; resting on the right end slides them on into the next folders, and a click shows that photo" width="400"> |
| An animated picture, paused and stepped like a video | Delete hides a file, and Undo brings it back |
| <img src="docs/images/animation.webp" alt="An animated picture of an owl plays, pauses and steps on a few frames. A drag along the seek bar goes back, and it plays on" width="400"> | <img src="docs/images/hide.jpg" alt="A barn owl with a note at the bottom saying Hidden from the library, and an Undo button" width="400"> |

### Comics

| Two pages at a time | One long column | Tiles flip through the pages |
|:--|:--|:--|
| <img src="docs/images/comics.webp" alt="A shelf of Pepper&Carrot episodes with their page counts; one opens at its cover and turns two pages at a time, then a click in the filmstrip goes back to an earlier page" width="256"> | <img src="docs/images/comics-vertical.webp" alt="A Pepper&Carrot episode read as one long column of pages, scrolled with the wheel" width="256"> | <img src="docs/images/book-flip.webp" alt="The pointer rests on a comic's tile, which shows its pages one after another, and then on the next comic's" width="256"> |

### Videos

| Video | The frame under the pointer on the seek bar |
|:--|:--|
| <img src="docs/images/video.webp" alt="Big Buck Bunny playing; the control bar appears, the pointer moves along the seek bar showing the frame at each point, and a click jumps there" width="400"> | <img src="docs/images/seek-preview.webp" alt="Moving the pointer along the seek bar shows the frame and time at each point" width="400"> |
| Video tiles play under the pointer | Motion photos play their few seconds |
| <img src="docs/images/library-video.webp" alt="Resting the pointer on video tiles plays them, muted; tiles show each length, and Continue watching lists videos stopped part way" width="400"> | <img src="docs/images/motion-photo.webp" alt="A motion photo opens: its few seconds of motion play once over the still, then it rests on the still" width="400"> |

### Several at once

| Two photos compared, zoomed and panned together | Four slideshows at once |
|:--|:--|
| <img src="docs/images/compare.jpg" alt="Two owls side by side in two panes" width="400"> | <img src="docs/images/split-4-slideshow.webp" alt="Four panes, each running its own slideshow" width="400"> |
| Panes filled from what you opened last | Picture in picture |
| <img src="docs/images/recent-row.webp" alt="An empty pane shows fans of the folders opened last. A click opens the sea folder there, and the row goes on to the next empty pane. A comic flips through its pages and opens. The row then slides on to a folder of flowers, which fills the last pane" width="400"> | <img src="docs/images/pip.webp" alt="The panes keep playing in a small window while the library is browsed underneath" width="400"> |

### Privacy

| Q locks rosier, with a password if you set one | Thumbnails stay blurred until you open a file |
|:--|:--|
| <img src="docs/images/lock.jpg" alt="The lock screen: colorful waves fill the window, with a box for the password in the middle" width="400"> | <img src="docs/images/blur.jpg" alt="The library with every thumbnail blurred: flowers, portraits, an owl and turtles can only be guessed at" width="400"> |
| Hide file and folder names; a folder shows its name under the pointer | Each has its own choice in the settings |
| <img src="docs/images/names.jpg" alt="The library with numbers for folder names in the sidebar. The folder under the pointer shows its name, owls, and the status bar gives only a size" width="400"> | <img src="docs/images/names-settings.jpg" alt="The Privacy page of the settings, with a picture of what Show and Hide do for file names and for folder names" width="400"> |

### Formats and more

| | |
|:--|:--|
| Panes | 1, 2 or 4 at once, each with its own folder and slideshow |
| Pictures | JPEG, PNG, WebP, AVIF, HEIC, JPEG XL, camera RAW, PSD, Krita, CLIP STUDIO PAINT and more |
| Small pictures | Sharpened when they fill the screen, if you turn it on |
| Bursts, RAW and JPEG | One tile for the photos of a burst, and for a RAW file with its JPEG |
| Comics | CBZ, CBR, CB7, CBT, PDF and picture EPUB, two pages at a time or one long column |
| Videos | MP4, MKV, WebM, MOV and more, 0.25× to 4×, with subtitles |
| 360° and VR180 | Look around with the mouse, no headset needed |
| Library | Search as you type, sort, stars, favorites, folder colors |
| Where you left off | Panes, videos and books open where you stopped |
| Languages | 11, following the system or picked in the settings |

[Every format and feature](docs/features.md)

## Compared with other viewers

| | rosier | [Photos](https://apps.microsoft.com/detail/9wzdncrfjbh4) | [Preview](https://support.apple.com/guide/preview/welcome/mac) | [Gwenview](https://apps.kde.org/gwenview/) | [IrfanView](https://www.irfanview.com/) | [XnView MP](https://www.xnview.com/en/xnviewmp/) |
|:--|:--|:--|:--|:--|:--|:--|
| HEIC / HEIF photos | Yes | Yes (paid) | Yes | Yes | Yes | Yes |
| HEVC (H.265) videos | Yes | Yes (paid) | Yes | ? | ? | Yes |
| Comics (CBZ) read as a book | Yes | ? | ? | No | ? | No |
| Comics in one vertical column | Yes | ? | ? | No | ? | No |
| Pictures side by side | Yes | Yes | ? | Yes | Yes | Yes |
| Several videos at once | Yes | ? | Yes | Yes | ? | ? |
| Picture in picture | Yes | Yes | Yes | No | ? | No |
| Thumbnail library | Yes | Yes | ? | Yes | Yes | Yes |
| Private mode | Yes | ? | ? | No | ? | ? |
| Edit and save | No | Yes | Yes | Yes | Yes | Yes |
| Batch convert and rename | No | No | Yes | ? | Yes | Yes |
| Print | No | Yes | Yes | Yes | Yes | Yes |

Checked in December 2026. ? means we found no clear answer. Photos is Windows 11's, with Media Player for videos; Preview is the Mac's, with QuickTime Player for videos. Photos opens HEIC photos and HEVC videos once the HEVC Video Extensions are bought in the Microsoft Store, unless the PC came with them. Gwenview opens HEIC where the distribution builds its image plugins with HEIF, and IrfanView with a free codec added.

## Install

| OS | Install with |
|:--|:--|
| Windows | Portable `.zip` (x64 and ARM) |
| macOS | `.dmg` or `.zip` (Apple silicon) |
| Linux | `.deb`, `.rpm`, `.apk`, `.AppImage`, or `.tar.gz` (x86_64 and ARM) |

Prebuilt archives are published on [GitHub Releases](https://github.com/yasuO-z/rosier-meta-indexer/releases). `x86_64` is for Intel and AMD, `aarch64` for ARM (Snapdragon, Apple silicon, Raspberry Pi 5 and the like).

### Windows

Extract the `.zip` archive from [Releases](https://github.com/yasuO-z/rosier-meta-indexer/releases) and run `rosier-meta-indexer.exe`. `libmpv` is included. Because the binary is unsigned, SmartScreen may warn on the first run: choose "More info", then "Run anyway".

Rosier appears in Explorer's "Open with" for pictures, videos and books, and adds a Start menu entry for your user on first run. No file type's default app changes automatically.

### macOS

Download the `.dmg` or `.zip` from [Releases](https://github.com/yasuO-z/rosier-meta-indexer/releases). Open the `.dmg` and drag `Rosier Meta Indexer.app` to Applications, or unzip the `.zip` and move `Rosier Meta Indexer.app` there. `libmpv` is included. The app is not notarized by Apple, so macOS stops it the first time:

| Step | |
|:--|:--|
| 1 | Open Rosier. macOS says it cannot check it; choose Done. |
| 2 | Open System Settings > Privacy & Security, scroll to Security, and choose Open Anyway next to the message about Rosier. |
| 3 | Confirm with your password. Rosier opens, and from then on it opens normally. |

On macOS 14 and earlier, right-clicking `Rosier Meta Indexer.app` and choosing Open does the same.

### Linux

| Package | For | libmpv (video, AVIF, HEIC) |
|:--|:--|:--|
| `.deb` | Debian, Ubuntu, Linux Mint | installed with it |
| `.rpm` | Fedora, openSUSE | installed with it when your repositories have it |
| `.apk` | Alpine Linux 3.24 and later | installed with it |
| `.AppImage` | any distribution with glibc 2.35 or newer | included |
| `.tar.gz` | any distribution with glibc 2.35 or newer | install it yourself (below) |

Debian and Ubuntu:

```sh
sudo apt install ./rosier-meta-indexer-*-x86_64-unknown-linux-gnu.deb
```

Fedora:

```sh
sudo rpm --import https://raw.githubusercontent.com/yasuO-z/rosier-meta-indexer/main/packaging/linux/rosier-meta-indexer.gpg.asc
sudo dnf install ./rosier-meta-indexer-*-x86_64-unknown-linux-gnu.rpm
```

AppImage: make it executable and run it.

```sh
chmod +x rosier-meta-indexer-*-x86_64-unknown-linux-gnu.AppImage
```

<details>
<summary>Alpine</summary>

```sh
sudo apk add --allow-untrusted ./rosier-meta-indexer-*-x86_64-alpine-linux-musl.apk
```

</details>

<details>
<summary>.tar.gz</summary>

Install libmpv from your distribution (`libmpv2` on Debian and Ubuntu, `mpv-libs` on Fedora, `mpv` on Arch), extract the archive and run `rosier`. The first screen asks for your folders; outside a package it also adds rosier to the app menu.

</details>

<details>
<summary>Build from source</summary>

You need Rust (see `rust-toolchain.toml`), `libmpv`, and `libjpeg-turbo`. On Debian and Ubuntu:

```sh
sudo apt install libturbojpeg0-dev libxkbcommon-x11-dev libwayland-dev libvulkan-dev libfontconfig-dev libx11-xcb-dev
cargo build --release --locked
```

</details>

<details>
<summary>Verifying a release</summary>

Each release includes `checksums.txt` signed with both GPG (`checksums.txt.asc`) and cosign (`checksums.txt.sigstore.json`), signed `.rpm` packages, SLSA provenance (`rosier-meta-indexer-<tag>.intoto.jsonl`), GitHub build attestations, and a CycloneDX SBOM (`rosier-meta-indexer-<tag>-sbom.cdx.json`). With the files of one release in the current directory, `<tag>` being its tag (such as `v0.1.0`):

```sh
sha256sum --ignore-missing --check checksums.txt
```

```sh
curl -fsSL https://raw.githubusercontent.com/yasuO-z/rosier-meta-indexer/main/packaging/linux/rosier-meta-indexer.gpg.asc | gpg --import
gpg --verify checksums.txt.asc checksums.txt
```

```sh
sudo rpm --import https://raw.githubusercontent.com/yasuO-z/rosier-meta-indexer/main/packaging/linux/rosier-meta-indexer.gpg.asc
rpm --checksig rosier-meta-indexer-<tag>-x86_64-unknown-linux-gnu.rpm
```

```sh
cosign verify-blob --bundle checksums.txt.sigstore.json --certificate-identity "https://github.com/yasuO-z/rosier-meta-indexer/.github/workflows/release.yml@refs/tags/<tag>" --certificate-oidc-issuer https://token.actions.githubusercontent.com checksums.txt
```

```sh
slsa-verifier verify-artifact <archive> --provenance-path rosier-meta-indexer-<tag>.intoto.jsonl --source-uri github.com/yasuO-z/rosier-meta-indexer --source-tag <tag>
```

```sh
gh attestation verify <archive> --repo yasuO-z/rosier-meta-indexer
```

</details>

## Commands

`rosier ~/Pictures` opens the viewer with that folder in the library; `rosier` alone opens the library as you left it. The commands below work on the library without opening a window.

| Command | What it does |
|:--|:--|
| `rosier add PATH...` | adds folders to the library, without scanning them |
| `rosier remove [--dry-run] PATH...` | takes folders out of the library; files stay, their stars, favorites, files hidden one by one and history go |
| `rosier list [--json]` | the folders in the library, with how many files are there and missing |
| `rosier scan [--json] [PATH...]` | updates the index of every folder, or of the ones given |
| `rosier info [--json]` | version, OS, where the database and caches are, what the library holds, whether libmpv loads |
| `rosier install-desktop` | adds rosier to the app menu (Linux), or to the Start menu and Explorer's Open with (Windows) |

```sh
rosier add ~/Pictures
```

```sh
rosier scan
```

```text
PATH                ADDED  CHANGED  MISSING  UNREADABLE  ERROR
/home/you/Pictures  1250   0        0        0           -
```

UNREADABLE counts the folders and files that could not be read (a folder counts once, however many files it holds); their files keep their state; dates taken and video lengths are read when the viewer opens.

```sh
rosier info
```

```text
FIELD            VALUE
version          0.1.0
os               linux
architecture     x86_64
database         /home/you/.local/share/rosier-meta-indexer/rosier.db
cache            /home/you/.cache/rosier-meta-indexer
database_status  created
sources          1
present          1250
missing          0
libmpv_loadable  true
gui_running      false
```

The output above is shortened: `info` also prints the session and language files and counts by kind, favorites, stars and the cache. Review file paths for personal information before sharing the output in a bug report. `add`, `remove` and `scan` need rosier closed and stop with exit code 4 while it runs; `list` and `info` work any time and never create a database. A folder named like a command opens as `./add`. `ROSIER_DB` points rosier at another database. Exit codes: 0 done, 1 failed, 2 wrong arguments, 3 not in the library (a path that is not a registered folder, or `list` before any database exists), 4 rosier is running or the database is busy.

## Keys

Press `?` in rosier for the keys that work on the screen you are on. On macOS, Command (⌘) takes the place of Ctrl.

| Key | Library | Viewer |
|:--|:--|:--|
| ←, → | Move | Previous, next (the other way in a book read right to left; back through what was shown when shuffled) |
| ↑, ↓ | Move | Scroll in vertical scroll; volume for a video |
| PgUp, PgDn | Page up, down, the view with the selection | Previous, next (a screen in vertical scroll); chapters for a video that has them |
| Home, End | First, last | First, last (top, end in vertical scroll) |
| Enter | Open (on the first screen: add a folder, then open) | In an empty pane, open the folder or book chosen with ← → |
| Tab | Keys to the sidebar or back to the tiles; in the sidebar ↑ ↓ move, → opens, ← closes, Enter shows the folder, C opens its colors | Next pane |
| Ctrl + F | Search | |
| Ctrl + B | Show or hide the sidebar | |
| Ctrl + , | Settings | Settings |
| F | Favorite | Favorite |
| Space | | Play or pause; on a still picture, start a slideshow |
| Wheel | Scroll | Previous, next; over the seek bar ±5 s, over the speaker ±5 volume |
| Ctrl + wheel, or a pinch on a touchpad | Tile size | Zoom; column width in vertical scroll (also Ctrl + −, +) |
| Ctrl + 1 to 5, Ctrl + 0 | Stars, none | Stars, none |
| 0 | | Chosen fit or actual size |
| X or the right mouse button, held | | Magnifier around the pointer (the wheel changes how much) |
| Ctrl + R | | Turn the picture (with Shift, back) |
| M | | Mute or unmute the pane |
| Z | | Keep zoom for the next picture |
| B | | Book view: one page or two (Shift + B shifts the pairs by a page) |
| D | | Bookmark the page |
| Delete | | Hide the file from the library and show the next one (Ctrl + Z within five seconds brings it back) |
| R | | Shuffle, play in order, loop or repeat one |
| −, + | | Slideshow interval |
| Y | | Zoom and pan all panes together |
| E | | Sync settings, so what is set for one pane goes to all and they step together |
| I | | Info: file name and size, camera, lens, exposure, date taken |
| O | | Mark clipped highlights and shadows |
| V | | 360° or 180° view |
| `[` `]` | | Back or forward 10 s |
| `,` `.` | | One frame back or forward |
| `<` `>` | | Slower, faster (Backspace: normal) |
| C, A | | Next subtitles, next audio track |
| 1, 2, 4 | Panes | Panes |
| P | Picture in picture | Picture in picture (Space, ←, → work in its window, P or Esc closes it) |
| F11 | Full screen | Full screen |
| Ctrl + Shift + N | Private mode, which keeps no history | Private mode |
| Q | Hide everything, and again to go back | Hide everything, and again to go back |
| Esc | | Back to the library |

## License & Credits

- Licensed under the [MIT License](LICENSE).
- Original project: [nao1215/rosier](https://github.com/nao1215/rosier) by Naohiro CHIKAMATSU and its contributors.
- Fork maintained by [yasuO-z](https://github.com/yasuO-z).
- Pictures in this README: see [docs/images/CREDITS.md](docs/images/CREDITS.md).
