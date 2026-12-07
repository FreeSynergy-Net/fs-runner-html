# fs-runner-html

The code arrives on review branches first; `main` is only the starting point. **EXPERIMENTAL. Not for production.** It is built on Blitz 0.3 beta, which is itself a beta engine.

fs-runner-html turns HTML and CSS into a picture. It is a runner (a small service that does one job for other programs) behind the contract `render.capnp` from [fs-interfaces](https://github.com/FreeSynergy-Net/fs-kernel-interfaces): HTML/CSS in, an RGBA8 picture (straight alpha, sRGB) out. The engine is [Blitz](https://github.com/DioxusLabs/blitz) (CPU rendering), put behind an adapter (trait `HtmlRenderer`, pattern Adapter), so the engine can be exchanged later without changing the contract.

## What it does

- Serves the contract over a Unix socket, using `fs-rpc` (transport and caller check) like our other module services. It is stateless and ends after 60 seconds without a connection.
- Renders a page at a given width, optional height, scale and colour scheme, with optional extra stylesheets.
- Supports what Blitz supports; for CSS, Blitz publishes a status page, and gaps there are gaps here. We tested `var()`, `calc()`, `color-mix()`, flex, grid, tables, `prefers-color-scheme` and `data:` images (SVG, PNG) with sample pages and pixel tests. We did not test beyond that.

## What it does not do

- **No network.** Every `http:`/`https:` address is refused (501, `render.html.net`); sub-resources with another scheme only produce a warning.
- **No JavaScript.** There is no script engine in the build (`render.html.script` is reported as not offered).
- `file:` and `data:` addresses work only below a root directory given by the caller.
- No PNG output through the service. PNG exists only in the command line check tool.
- `file:` is read on Linux only (see Security). On Windows and macOS `file:` is refused (501, `render.html.file`; the support report says `render.html.file` is not offered); `data:` works everywhere.

## Security

The service is a socket service. Files are opened once, with `openat2` and `RESOLVE_BENEATH`, relative to an open handle of the root directory, so `../`, absolute paths and symlinks that leave the root are refused (403) without any string comparison. Only regular files are opened (maximum 32 MiB), `data:` addresses are limited to 32 MiB, and sizes are computed in 64 bit and checked before drawing (400/413/501 as problem types).

- **One render at a time.** The place is held by the render thread until it is done, so a client that cancels or disconnects cannot stack renders.
- **Deadline.** A render runs on its own thread (64 MiB stack, because layout and paint recurse over the nesting depth of the page). If it takes longer than the deadline (default 10 seconds; `FS_RUNNER_HTML_DEADLINE_SECS` sets whole seconds above 0), the caller gets a problem of type `deadlineProblemType` (504) when the answer can still leave and after 500 ms the process ends with **exit code 75**. A thread cannot be stopped, so the process is the border; the launcher must start the service again.
- **Budget per render.** At most 256 fetches (also failed ones) and 64 MiB of resources together; Blitz limits only the depth of `@import` and iframes, so the width is limited here. When the budget is used up nothing more is loaded and one line goes into `warnings`.
- **Nesting.** A page nested deeper than 512 elements is refused (413); the walk is iterative, so the check itself cannot overflow the stack. Parsing very deep pages is slow (100000 nested `<div>` took 124 s in a debug build), the deadline covers that.
- **Limits of the contract.** `limits` reports finite values for all eight fields: HTML 16 MiB (`maxHtmlBytes`, also for a document loaded by `address`: a `file:` is measured before it is read, a `data:` after decoding), one style sheet 1 MiB, 32 style sheets, 1 MiB for all together. A limit of 0 in the size fields would mean "offers nothing" (413). A CSS or HTML file that the page loads is held to the style sheet / HTML limit by the end of its path (`.css`, `.html`, `.htm`; the fetch carries no kind), everything else to 32 MiB.
- **Sizes.** The device width and height are at most 65535 (the painter takes 16 bit sizes); more is 413 before anything is drawn. The request limits (HTML 16 MiB, CSS 1 MiB, 32 style sheets) are checked before the texts are copied.
- **`root` must belong to the caller.** A file is opened once and the kernel keeps the path below the root, but nothing stops a hard link: a hard link below `root` to a file outside is a normal file inside. Only give a `root` that no other user can write to.
- **An Opus review of this module has not happened yet; it is needed before any release.**

## Build

```sh
cargo build --release
```

- `python3` is needed **at build time**. It is a foreign dependency of the stylo crates (Servo's CSS engine), not part of our code; we write no Python.
- `fontconfig` is loaded at run time (dlopen), so the build needs no `fontconfig-devel`. A package must declare `Requires: fontconfig`. Without it, no system fonts are found.
- The first release build took about 2 minutes and 3 GB of RAM on our machine; the binary is about 19 MiB. The dependency tree is large (about 415 packages) because `fs-rpc` still pulls in the object database; this is known and will be reduced.

## Licences

Our code: MIT OR Apache-2.0 (see `LICENSE-MIT`, `LICENSE-APACHE`). Dependencies: almost all MIT and/or Apache-2.0 (and Unicode, Zlib, BSD and similar). **14 packages are MPL-2.0** (file-level copyleft): app_units, cssparser, cssparser-macros, dtoa-short, selectors, the stylo family (stylo, stylo_atoms, stylo_derive, stylo_dom, stylo_static_prefs, stylo_traits), to_shmem, to_shmem_derive and uluru. We use them unmodified. `stylo_taffy` is `MIT OR Apache-2.0 OR MPL-2.0` (we take it under MIT/Apache-2.0), and `r-efi` offers `LGPL-2.1-or-later` only as one choice of three (we take it under MIT/Apache-2.0). `cfg_block 0.1.1` has no `license` field in its package; we have not checked its repository for a licence yet. No other GPL or LGPL package is in the tree (from `cargo metadata`, 30.11.2026).

## AI collaboration

AI (Claude, Anthropic) took part in design and code. Review by humans and further checks (tests, CI gates) follow; the security review is still open.

## Blitz

Blitz is the territory of its authors. We open no issues or pull requests there without the explicit decision of our maintainer; engine problems are collected here first.
