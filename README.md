# KeyStitch Native

**English** · [한국어](./README.ko.md)

```text
Ctrl ─── KeyStitch ─── ⌘
```

**One keyboard. Two computers.**

> Share your Windows keyboard, mouse, and clipboard with your Mac.

[Beta setup](packaging/BETA.md) · [Input tests](macos-vhid/README.md) · [Source & license](#upstream-and-license)

## The first letter

The same four keys tell you which input source your Mac is using.

<kbd>r</kbd> <kbd>k</kbd> <kbd>s</kbd> <kbd>k</kbd>  →  **가나** in Korean (2-set)  ·  **rksk** in English

Switch from English to Korean and start typing immediately. Sometimes the Mac still types **r** when you expect **ㄱ**.

> The shortcut had finished. macOS was still switching languages.

## A 20 ms pause

With the `Fn+F19` shortcut, KeyStitch waits **20 ms** after releasing Fn before it sends the next key to the Mac’s virtual keyboard.

In a [Windows-to-Mac replay](macos-vhid/README.md#actual-windows-to-mac-wire-and-browser-result), all **25 rounds** matched the expected text across 50 language switches and 450 input events.

In a separate [physical keyboard test](macos-vhid/README.md#physical-windows-keyboard-and-mouse-session), both Chrome and Safari on the Mac received **가나abc** exactly as typed on the Windows keyboard.

## A keystroke across two operating systems

```mermaid
flowchart LR
    A["Windows keyboard and mouse"] --> B["IME and input mapping"]
    B --> C["Authenticated input handoff"]
    C --> D["macOS Virtual HID"]
    D --> E["Native key and pointer events"]
```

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

```text
test result: ok. 17 passed; 0 failed; 3 ignored
test result: ok. 3 passed; 0 failed; 0 ignored
```

The beta has no dedicated configuration GUI yet. Its representative evidence is the native input pipeline, the source tests and the recorded physical cross-host evaluation.

```sh
cargo test --locked --no-default-features --lib
cargo test --locked --no-default-features --lib -- --ignored --test-threads=1
```

## Current status

Source snapshot: **0.2.0-beta.1**. The current personal beta is Windows sender → macOS receiver, with an approved Karabiner Virtual HID driver. Local packages are for evaluation. A public signed installer, notarization, graphical configuration, and unattended distribution remain future work.

For configuration, native build, and rollback steps, see [the beta guide](packaging/BETA.md). No public installer is attached to this source snapshot.

## Upstream and license

KeyStitch Native is a GPL-3.0-or-later derivative of [Lan Mouse](https://github.com/feschber/lan-mouse), developed to make cross-platform input feel reliable on a Windows/Mac desk. This repository preserves the upstream history and the subsequent KeyStitch work. The earlier Barrier-based KeyStitch experiment is a separate codebase.

- Built on [Lan Mouse](https://github.com/feschber/lan-mouse), base commit [`d271ff6`](https://github.com/feschber/lan-mouse/commit/d271ff63b73976a015d2c7917ef3ebf605f0d81d).
- [Preserved Lan Mouse documentation](UPSTREAM.md) includes upstream capabilities and the fork's extended configuration examples.
- [GPL-3.0-or-later](LICENSE), as stated in the source manifest.
