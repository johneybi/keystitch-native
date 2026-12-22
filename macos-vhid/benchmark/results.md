# Mac Virtual HID input-source timing evidence

Recorded 2026-12-22 on Apple Silicon macOS 26.5, official Karabiner Virtual HID Device v8.9.0 and Apple Korean 2-set / ABC, with the user's existing macOS Fn+F19 shortcut. This was a standalone virtual-keyboard driver experiment using focused browser fields, independent of Lan Mouse's network and the active Input Leap installation.

Each cell represents 25 exact repetitions of `가나abc`, or 50 input source switches. All cases in the table emitted `CASE_COMPLETE` from the driver harness; the browser field contained the complete expected string.

| Browser | Field | 0 ms | 20 ms | 50 ms |
|---|---|---:|---:|---:|
| Safari | textarea | 25/25 | 25/25 | 25/25 |
| Safari | contenteditable | 25/25 | 25/25 | 25/25 |
| Chrome | textarea | 25/25 | 25/25 | 25/25 |
| Chrome | contenteditable | 25/25 | 25/25 | 25/25 |

Overall: 300/300 complete bidirectional sequences, 600 input-source changes. Each delay had 100/100 complete sequences. The original six Safari observations were sampled too early (the harness reported five aborted cases; the sixth completed after the browser captured its text). The sampling interval was corrected from 13.5 s to 19 s plus the selected delay times 50, and the entire Safari comparison was repeated before starting Chrome. The table uses those 12 full cases only. Raw final strings are preserved in [results.json](results.json).

The 0 ms condition removes only the added delay after releasing Fn; the chord itself holds Fn for 20 ms before F19, F19 for 35 ms, then 20 ms before releasing Fn. Ordinary keys were held 25 ms with 20 ms between keys. These results support using no additional post-switch sleep in the prototype. They do not measure a zero-duration chord or Windows capture-to-Mac latency. Native applications, Secure Input, Gureum and a real Windows-to-Mac connection were not part of this comparison.

Follow-up: the integrated sender/receiver path later reproduced a first-keystroke race at 0 ms. The Fn+F19 profile therefore uses a measured 20 ms guard. See [stage 3 replay evidence](stage3-local-results.json).
