# KeyStitch macOS Virtual HID prototype

This independent Lan Mouse fork adds an opt-in `macos-vhid` emulation backend. The existing `macos` backend remains the default. All emulated keyboard reports use the Karabiner Virtual HID driver; pointer events use Lan Mouse's existing CoreGraphics implementation. The input source preference stays with macOS. The backend does not call TIS APIs or generate Unicode text. The explicit Fn+F19 profile includes the measured first-keystroke guard described below.

## Development build

- macOS, Apple clang with C++23 support, Rust, and the official Karabiner-DriverKit-VirtualHIDDevice v8.9.0 SDK/source (protocol 7).
- The official driver and daemon must already be installed and the driver approved. These commands do not install the driver or a LaunchDaemon.

From the repository root:

```sh
cargo build --no-default-features --features macos-vhid --locked
macos-vhid/build.sh /absolute/path/to/Karabiner-DriverKit-VirtualHIDDevice
cargo test -p input-emulation --no-default-features --features macos-vhid --locked
```

The helper script pins the SDK to the official v8.9.0 commit and runs its local decoder self-test. For a controlled runtime test, start the official driver daemon if needed, start the foreground helper with `sudo target/keystitch-vhid/helper "$(id -u)"`, then launch the ordinary-user Lan Mouse binary with `--emulation-backend macos-vhid` and a test-only config and port. The helper accepts one connection from the explicitly authorized UID, checks the driver's readiness and quits on disconnect. The app must have macOS accessibility and input control permission for its pointer path. Do not run the application as root. The experimental mode requires an explicit feature and backend selection and fails when the helper is missing or unavailable.

A focused connection probe can be run as the ordinary user while the foreground helper is waiting. It verifies the actual Rust connection, root peer credentials, readiness handshake and an empty report ACK without typing or needing CoreGraphics permissions:

```sh
cargo test -p input-emulation --no-default-features --features macos-vhid --locked -- --ignored --exact macos_vhid::tests::helper_hardware_probe
```

The user-side backend maps evdev keys via the upstream keycode crate's USB keyboard page and tracks pressed modifiers and keys per remote handle. Linux KEY_FN (464) maps to Apple top-case Fn usage 0x03, F19 maps to keyboard usage 0x6e, and Hangul/Hanja remain HID LANG1/LANG2. A sender-side mapping to the user's native shortcut is a separate milestone. Consumer usages outside the keyboard page and special keys without a mapping are currently unsupported and logged. MacOS provides key repeat for a held HID key.

## Local protocol v1

One root-owned helper listens at `/var/run/keystitch-vhid.sock`. The socket is mode `0600` and owned by the permitted user; the helper checks `getpeereid`, and the Rust client verifies that the peer is root. The helper exits on EOF, malformed frames, driver loss, or termination and releases both keyboard and Fn reports before it removes its own socket. The foreground helper deliberately has no restart service, network port, configuration parser, or arbitrary action endpoint.

- Server sends one byte `1` after the virtual keyboard becomes ready.
- Client sends a fixed 35-byte frame: version `1`, USB modifier mask, Fn flag (0 or 1), then 32 keyboard-page usage bytes with zero for empty slots.
- Each accepted report receives byte `1`. An ACK means the local dispatcher accepted the report, with no guarantee of foreground IME composition or hardware completion.
- An empty snapshot releases all keys. Local I/O errors close the connection. A 32-key overflow fails closed. Removing a remote handle preserves keys still held by another handle.

The initial foreground probe serves one client at a time. The managed startup and recovery path is described below. Public distribution still requires signed packaging. Secure Input and compound modifiers with CGEvent pointer actions need real-device tests. Window-edge behavior, Windows key remapping, clipboard, mouse side buttons and Windows/Mac end-to-end testing remain outside this code change.

## IME latency benchmark

The `benchmark/` harness uses a separate virtual keyboard and a loopback browser page. It does not capture a physical keyboard or connect to the active KVM app. Build it from the repository root with `macos-vhid/benchmark/build.sh /absolute/path/to/Karabiner-DriverKit-VirtualHIDDevice`. Run `python3 target/keystitch-vhid-benchmark/test_server.py`, then in a separate terminal run `sudo target/keystitch-vhid-benchmark/run-with-daemon.sh session`. Open the loopback URL `http://127.0.0.1:49174/?browser=safari` or `?browser=chrome` and click the 0/20/50ms benchmark button. Each case sends 25 repetitions through the actual driver. The script requires a recent heartbeat from the foreground test field, aborting on blur. The temporary wrapper shuts down only the official daemon it started. Click the stop button after both browsers and stop the loopback server.

The benchmark assumes Apple Korean 2-set plus ABC and a pre-existing macOS Fn+F19 input source shortcut. Either starting source is accepted (`가나abc` or `rksk뮻` per repetition). `0 ms` specifies the additional delay after the Fn-release report; the Fn+F19 chord itself still has press and release intervals. See the recorded comparison in `benchmark/results.md`.

## Windows sender profile (stage 3)

For a dedicated Windows-to-Mac test config set `macos_ime_remap = true` at the top level of the sender TOML. It is opt-in and currently applies to all outgoing captures in that configuration. Keep a separate config for other destinations. The Windows capture layer normalizes the Korean virtual-key/scan variants and standard Right Alt/Ctrl. `LAN_MOUSE_LOG_LEVEL=trace` logs the raw hook VK, scan and flags only during remote capture.

- Right Alt or Hangul tapped within 200 ms emits a logical Hangul key tap. If another key, a mouse click or scrolling intervenes, or the timeout elapses, it emits Right Command instead. Mouse movement alone does not promote the tap.
- Select `emulation_backend = "macos-vhid-fn-f19"` on the Mac when its existing input-source shortcut is Fn+F19. The receiver serializes the native Fn/F19 press/release reports at the measured 20/35/20 ms cadence, then guards the first subsequent key for 20 ms. The first integrated browser trial showed a source-change race without that guard.
- `macos-vhid` continues to send physical LANG1 for users whose system recognizes that usage. Both profiles leave the Mac input-source shortcut settings in OS control.
- On leave or disconnect, the sender cancels pending taps and releases the keys it actually emitted; release-bind handling still uses physical keys. The underlying DTLS UDP transport retains its existing loss/reordering limitations.

2026-12-22: the real root helper socket handshake and empty report ACK passed on Mac with UID 501. The helper exited and removed its socket. No non-empty HID input was sent in this handshake probe.

### Isolated cross-host wire test

With `cargo build --no-default-features --features macos-vhid` on Mac and `cargo build --no-default-features` on Windows, `ime-wire-probe` can exchange one fixed, three-round test fixture through Lan Mouse's real DTLS listener and event encoding without starting capture or the normal daemon. Create a separate certificate on each host with `ime-wire-probe fingerprint <absolute-test-cert.pem>`. Exchange only the printed fingerprints. Launch `ime-wire-probe receive 24990 <Mac-cert> <Windows-fingerprint>` and then `ime-wire-probe send <Mac-IP>:24990 <Windows-cert> <Mac-fingerprint>`. Both peers pin the other certificate; a mismatched, missing or reordered event fails the fixture. Windows generates the physical source events using the same sender remapper, and the Mac compares against an independent expected logical sequence.

For a browser replay on Mac, start the official driver and foreground helper and the benchmark loopback server. Arm the test field with Fn+F19 and 3 rounds. Pass `--arm-file <absolute-path-to-test-arm.txt>` to the receiver. It only plays the verified fixed sequence, checks the local focus heartbeat before each event and uses the keyboard portion of the production backend without pointer capture or CoreGraphics permissions. The existing global KVM hooks are unnecessary for this fixture. Physical Windows hook capture, mouse edge crossing, and real user typing still require a coordinated hardware session.

The wire fixture defaults to three rounds and also supports `--rounds 25` on both endpoints. The receiver's browser arm must select that same count. On December 22, 2026, a full loopback DTLS-to-native-HID Safari replay with no guard produced `rkskaㅠㅊrksk뮻rksk뮻` instead of `rksk뮻` repeated three times. Keeping a 20 ms guard after the final Fn-release report yielded an exact match across 25 repetitions (450 wire events, 50 source switches). The initial source was Korean, so the reversed pattern is expected. The raw strings and both test outcomes are preserved in [stage3-local-results.json](benchmark/stage3-local-results.json). This is a Mac-local authenticated DTLS replay and does not establish physical Windows hook behavior.

### Actual Windows-to-Mac wire and browser result

On December 22, 2026 both machines used source commit `72a9bfe`. The Windows native GNU test executable sent 450 authenticated DTLS input events over the LAN, and the Mac receiver verified the entire sequence before replaying it through the production Virtual HID keyboard path into a focused Chrome textarea. The sender and receiver both exited successfully. All 25 repetitions (50 input-source switches) produced the exact expected text with the 20 ms guard. The initial source was Korean, so the expected sequence was `rksk뮻` repeated 25 times. See [cross-host result](benchmark/stage3-cross-host-results.json).

The existing Input Leap connection remained established on TCP 24800 during the test. The isolated probe never started the competing global keyboard or mouse hook. This establishes cross-host transport, the synthetic sender remapper, and actual Mac IME composition; physical Windows hook capture, cursor boundary transfer, mouse side buttons and live typing were tested separately in the following session.

### Physical Windows keyboard and mouse session

On December 22, 2026 both hosts ran the full production debug daemon from `6b4eb69` with a separate authenticated test configuration. The Windows hardware right Alt key appeared in the hook as Korean VK `0x15` with scan `0x38` and was sent as logical Hangul. Mac used the native Fn+F19 profile with the 20 ms post-release guard. The existing KVM was temporarily stopped on both hosts and restored after the test, including its established TCP connection.

- Chrome recorded `가나abc` four times exactly. Safari recorded `가나abc` three times exactly. The Chrome fixture asked for three rounds, so its strict three-round comparison flagged the fourth complete round; the actual text contained no missing or incorrect characters.
- Physical screen transfer and return worked in the user trial. Windows logged 22 entries and 22 leaves, plus 125 remote-region releases. Mac logged repeated barrier events and Enter messages. The user reported no observable bounce in the final trial, but the repeated boundary activity still needs an extended stability test.
- Windows sent five back button pairs and one forward pair; Mac received the same counts. Chrome reported trusted DOM events for both side buttons and correlated backward navigation. Safari had correlated backward page transitions but no forward report in its test window. The user reported successful back and forward navigation in both browsers. Forward navigation remains without independent event correlation in both browsers.

See [physical-session result](benchmark/stage3-physical-results.json) for the actual text, button counts, navigation events and restoration checks. This short session supports continuing the Virtual HID implementation and leaves long-running boundary stability and independently correlated forward navigation for follow-up.

### Handoff stability

Production handoffs use a nonzero session serial in Enter, Ack, Leave and authenticated input datagrams. Repeated Enter messages acknowledge the same visit without releasing local capture again. Input is buffered in order until the peer acknowledges, and adjacent movement can be combined while waiting. A handoff times out after 700 ms without acknowledgement. Return discards further input for the completed visit and retries its Leave notice; old packets cannot close or reopen a newer visit. The serial is appended to the existing payload, and an older peer that replies with Ack(0) uses the legacy path, which retains its earlier ordering limitations.

On Windows and Mac, a released edge is rearmed after 8 pixels of inward movement. Mac capture also requires outward motion at the actual display edge and records its grab synchronously. These changes address the repeated boundary activity seen in the physical session above. They require a new two-machine hardware session to measure the resulting stability.

#### Stage 1 physical regression (December 22, 2026)

Both hosts tested the full production daemons at `46b8cca`. The user reported normal screen transfer, Korean/English switching, mouse side buttons, scrolling and dragging. Browser records independently show Chrome's exact `가나abc가나abc가나abc` and two backward and two forward navigations correlated with trusted button 3/4 events. This run did not record a Safari text submission; the earlier physical Safari result remains the direct browser evidence for that path.

The Windows log counted two entries, two returns, one remote-region release and one session acknowledgement. Mac recorded one left barrier, one Enter and one Leave, compared with 125 left barrier events in the preceding short session. These are different-duration trials, so the counts are descriptive, not a measured improvement percentage. Both hosts recorded two complete back and forward pairs each. The current trial showed no input errors reported by the user. The older installed Input Leap was restored, and its established connection was verified on both sides.

### Managed session lifecycle

The helper now accepts `--persistent <uid>` for launchd. It keeps its root-owned lock while running, checks whether an existing socket is actually stale before removing it, and serves sequential connections from the designated local UID. Each connection constructs a fresh device and releases its reports on exit. The original foreground mode and decoder self-test are still available. The application's keyboard backend sends an unchanged report periodically to detect a lost helper even with no active typing.

Use the vendor's launchd configuration for the installed Virtual HID Device daemon, a root-owned helper executable and the KeyStitch helper LaunchDaemon. The normal KeyStitch agent runs in the user's graphical login session. Templates are under `packaging/macos` and `packaging/windows`. Native capture/emulation retries are bounded with backoff, active peer connections are established before edge crossing, and stale connection tasks cannot change the status of a replacement connection. SIGTERM runs the same cleanup path as an interactive interrupt.

The `keystitch-agent --config <path>` entry point uses a strict application configuration and keeps its certificate beside that config by default. It writes a bounded-startup log in the configuration directory. On Windows it is a background executable without a console window. Installation and login activation are handled separately from development builds.
