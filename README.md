# KeyStitch Native

**Windows-to-Mac keyboard, mouse, and clipboard sharing · Rust personal beta**

KeyStitch Native is a GPL-3.0-or-later derivative of [Lan Mouse](https://github.com/feschber/lan-mouse), developed to make cross-platform input feel reliable on a Windows/Mac desk. This repository preserves the upstream history and the subsequent KeyStitch work. The earlier Barrier-based KeyStitch experiment is a separate codebase.

## What I built

- Native macOS Virtual HID keyboard emulation with explicit input-source switching and a measured first-keystroke guard.
- Windows Korean/English key normalization, keyboard and mouse-button mappings, and consistent release behavior across reconnects.
- Authenticated input handoff and a separate mutually authenticated clipboard channel for fresh text and images.
- Reversible login-session agents and local beta packaging for Windows and macOS.

## Architecture and evidence

| Area | Implementation / verification |
| --- | --- |
| Input mapping | [IME remapping](src/ime_remap.rs), [mouse mapping](src/mouse_mapping.rs), [handoff state](src/handoff.rs) |
| macOS input | [Virtual HID backend](input-emulation/src/macos_vhid.rs), [native helper](macos-vhid/helper.cpp) |
| Clipboard | [Native capture and transfer](src/clipboard/) |
| Cross-host evaluation | [Benchmarks and physical Windows-to-Mac evidence](macos-vhid/README.md) |
| Beta installation | [Personal beta setup and recovery](packaging/BETA.md) |

The measured experiments document the keyboard/IME path through Virtual HID, the authenticated wire replay, and physical keyboard/mouse tests at their recorded source revisions.

## Source verification

A clean Windows GNU checkout of the beta source passed 17 library unit tests and three isolated authenticated TCP/UDP loopback tests. The loopback cases use synthetic events and dummy input emulation, with no system clipboard access.

```sh
cargo test --locked --no-default-features --lib
cargo test --locked --no-default-features --lib -- --ignored --test-threads=1
```

## Current status

Source snapshot: **0.2.0-beta.1**. The current personal beta is Windows sender → macOS receiver, with an approved Karabiner Virtual HID driver. Local packages are for evaluation. A public signed installer, notarization, graphical configuration, and unattended distribution remain future work.

For configuration, native build, and rollback steps, see [the beta guide](packaging/BETA.md). No public installer is attached to this source snapshot.

## Upstream and license

- Built on [Lan Mouse](https://github.com/feschber/lan-mouse), base commit [`d271ff6`](https://github.com/feschber/lan-mouse/commit/d271ff63b73976a015d2c7917ef3ebf605f0d81d).
- [Preserved Lan Mouse documentation](UPSTREAM.md) includes upstream capabilities and the fork's extended configuration examples.
- [GPL-3.0-or-later](LICENSE), as stated in the source manifest.
