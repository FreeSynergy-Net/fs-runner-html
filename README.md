# fs-runner-html

**EXPERIMENTAL. Not for production.** It is built on Blitz 0.3 beta, which is itself a beta engine.

fs-runner-html turns HTML and CSS into a picture. It is a runner (a small service that does one job for other programs) behind the contract `render.capnp` from [fs-interfaces](https://github.com/FreeSynergy-Net/fs-interfaces): HTML/CSS in, an RGBA8 picture (straight alpha, sRGB) out. The engine is [Blitz](https://github.com/DioxusLabs/blitz) (CPU rendering), put behind an adapter (trait `HtmlRenderer`, pattern Adapter), so the engine can be exchanged later without changing the contract.

## What it does

- Serves the contract over a Unix socket, using `fs-rpc` (transport and caller check) like our other module services. It is stateless and ends after 60 seconds without a connection.
- Renders a page at a given width, optional height, scale and colour scheme, with optional extra stylesheets.
- Supports what Blitz supports; for CSS, Blitz publishes a status page, and gaps there are gaps here. We tested `var()`, `calc()`, `color-mix()`, flex, grid, tables, `prefers-color-scheme` and `data:` images (SVG, PNG) with sample pages and pixel tests. We did not test beyond that.

## What it does not do

- **No network.** Every `http:`/`https:` address is refused (501, `render.html.net`); sub-resources with another scheme only produce a warning.
- **No JavaScript.** There is no script engine in the build (`render.html.script` is reported as not offered).
- `file:` and `data:` addresses work only below a root directory given by the caller.
- No PNG output through the service. PNG exists only in the command line check tool.
- No time limit per render yet; no limit against endless layouts other than size.
- **Windows and macOS file access fallback: open.** The safe file opening below is Linux only; on other systems there is a fallback (canonicalize and compare) that has a gap between check and open and is untested.

## Security

The service is a socket service. Files are opened once, with `openat2` and `RESOLVE_BENEATH`, relative to an open handle of the root directory, so `../`, absolute paths and symlinks that leave the root are refused (403) without any string comparison. Only regular files are opened (maximum 32 MiB), `data:` addresses are limited to 32 MiB, and sizes are computed in 64 bit and checked before drawing (400/413/501 as problem types). One render runs at a time. **An Opus review of this module has not happened yet; it is needed before any release.**

## Build

```sh
cargo build --release
```

- `python3` is needed **at build time**. It is a foreign dependency of the stylo crates (Servo's CSS engine), not part of our code; we write no Python.
- `fontconfig` is loaded at run time (dlopen), so the build needs no `fontconfig-devel`. A package must declare `Requires: fontconfig`. Without it, no system fonts are found.
- The first release build took about 2 minutes and 3 GB of RAM on our machine; the binary is about 19 MiB. The dependency tree is large (about 415 packages) because `fs-rpc` still pulls in the object database; this is known and will be reduced.

## Licences

Our code: MIT OR Apache-2.0 (see `LICENSE-MIT`, `LICENSE-APACHE`). Dependencies: almost all MIT and/or Apache-2.0 (and Unicode, Zlib, BSD and similar). **15 packages are MPL-2.0** (file-level copyleft): the stylo family (stylo, stylo_traits, stylo_dom, stylo_atoms, stylo_derive, stylo_static_prefs), selectors, cssparser, app_units, dtoa-short, to_shmem, uluru. We use them unmodified. No GPL or LGPL.

## AI collaboration

AI (Claude, Anthropic) took part in design and code. Review by humans and further checks (tests, CI gates) follow; the security review is still open.

## Blitz

Blitz is the territory of its authors. We open no issues or pull requests there without the explicit decision of our maintainer; engine problems are collected here first.
