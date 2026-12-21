# Open work – fs-runner-html

Open items for this repo. Done = tick the line in the same commit that does the work.

- [ ] 21.12. Runner decisions · Pin the crates.io version, not git; takumi only as a noted second strategy; display in rgba8, JPEG XL lossless only on save, PNG only for export; the socket service runs like the other modules through fs-rpc, started by the launcher on demand, stops when idle, stateless contract (one call, one image); a must-have test page with calc and color-mix. (started)
- [ ] 21.12. Socket security review · The socket service is a security module: one review for the bundle, full test only before V1.
- [ ] 21.12. HTML runner before release: full test run and review · Also the two counter-test items of review r3.
- [ ] 21.12. HTML runner package fs-runner-html (experimental, loadable) · Own process, CPU drawing, network off, no JavaScript; interface first, then adapter, RPM and catalog; visible result: help page and theme sample page as picture; fs-browser later as a description on top. (started)
- [ ] 21.12. HTML runner RPM: Requires fontconfig (no devel package), MemoryMax and restart after watchdog end · Packaging settings.
- [ ] 21.12. HTML runner step 1 waits for three decisions · Adapter on Blitz 0.3.0-beta.6, CPU path to RGBA, contract render.capnp and render.html in fs-interfaces, network off (only data and file under root), python3 as build dependency; measurement and step 2 follow. (started, decision needed)
- [ ] 21.12. Report real numbers for the four limit values, machine-readable · Instead of 0.
