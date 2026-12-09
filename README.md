# VIvid-8GB (new base)

VIvid-8GB is a Windows compatibility runner for an Xbox Series title, tuned for graphics cards with 8 GB of
video memory. This branch is the new base: the community `larp` runtime (AMD 4.6.1 line) with VIvid's own
changes on top. It is developed and measured on an AMD Radeon RX 7600.

You bring your own legally obtained copy of the game; nothing from the game is in this repository.
It is not affiliated with or endorsed by the game's developer or publisher.

**Status:** work in progress. This branch is a snapshot of ongoing work, not a release.

## What VIvid adds on this base

- The per-frame graphics data is written straight into video memory instead of being copied there each frame
  (on by default). On the RX 7600 at a 720p render this lifted the average from about 26.5 to about 30.5
  frames per second on a scripted walk, with the same picture.
- Ports from the community forks for lower video memory use (about 1 GB less on an 8 GB card).

## Performance (snapshot, 9 Dec)

Radeon RX 7600 8 GB, Ryzen 7 5700X, 32 GB RAM, Series S profile, 720p render to 1080p with AMD FSR Quality.
Scripted walk, gameplay only:

| | Median fps | Time at 30 fps or more |
| --- | ---: | ---: |
| Previous base | 26.4 | 6 % |
| This branch | 30.9 | 59 % |

## Getting started

The runtime folder layout, setup, controls and troubleshooting are the same as the base this branch builds
on: see the [setup guide](docs/setup-and-quickstart.md), [troubleshooting](docs/troubleshooting-and-crashes.md),
[controls](docs/controls-and-input.md), [settings and environment switches](docs/environment-variables.md)
and the [base's own readme](docs/upstream-readme.md).

## Known issues

See [known issues](docs/KNOWN-ISSUES.md).

## Build from source

Install Git, Rust through rustup and Visual Studio Build Tools (Desktop development with C++ and the Windows
SDK). Then, from the checkout:

```powershell
cargo build --release --locked -p larp
```

## Credits and license

Free software under the GNU GPL version 3 or later; see the [license](LICENSE) and the [credits](CREDITS.txt).
