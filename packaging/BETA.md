# KeyStitch personal beta

The personal beta supports Windows as the input sender and Mac as the receiver. It uses a separately installed, approved Karabiner virtual HID driver on Mac. Packages are for local evaluation. Public installer signing and notarization, a graphical configuration interface and unattended distribution are future work.

## Setup

Extract both packages. On each computer generate the local public device fingerprint before setup. Keep the private key in its original device's configuration directory.

- Mac: `./configure-beta.sh fingerprint`
- Windows: `powershell -File .\configure-beta.ps1 -Mode fingerprint`

Configure each side with the other device's fingerprint. For example, use port 24990 on the Mac and 24991 on Windows, and the Mac's LAN address on Windows. Select the position of the Mac relative to Windows.

- Mac: `./configure-beta.sh receiver <Windows fingerprint> 24990`
- Windows: `powershell -File .\configure-beta.ps1 -Mode sender -PeerFingerprint <Mac fingerprint> -PeerAddress <Mac IP> -ListenPort 24991 -PeerPort 24990 -Position right`

Existing nonempty configurations are preserved. Clipboard sharing is enabled for the paired devices with these commands. It transfers fresh text and images. Set `clipboard_enabled = false` in either device configuration to disable sharing on that device. Only the public fingerprints need to be exchanged.

Install the Mac package with `./install-beta.sh`, using the login account. Grant KeyStitch Accessibility and Input Monitoring in System Settings when prompted. Run the permission request again if the second prompt is still needed. `open -na /Applications/KeyStitch.app --args --request-permissions`

Install the Windows package with `powershell -File .\install-beta.ps1`. Configuration and keys live outside the installed binaries. Allow the configured TCP and UDP ports on the trusted private LAN firewall if needed.

## Start, stop and recover

Close other input-sharing apps on both devices before activation. Mac activation is `./agent-control.sh start`. On Windows run `agent-control.ps1 start` from `%LOCALAPPDATA%\Programs\KeyStitch`. Each agent starts in the login session on subsequent sign-in. The corresponding `stop` command ends the session and disables its login start. `status` shows the registered agent. To return to a previous input-sharing app, stop KeyStitch on both devices and launch the previous app.

Configuration and `agent.log` are stored in `~/Library/Application Support/KeyStitch` on Mac and `%LOCALAPPDATA%\KeyStitch` on Windows. Preserve these directories during updates. Configuration is read on startup. Restart the agent after editing. Text and image clipboard contents are not included in the agent logs by default.

For Mac driver recovery, the privileged helper is managed by `com.keystitch.vhid-helper` and the vendor daemon by its own launchd label. Both are independent of the user agent. To remove the helper after stopping the user agent, run `sudo launchctl bootout system/com.keystitch.vhid-helper` and remove its specific plist and binary from `/Library/LaunchDaemons` and `/Library/PrivilegedHelperTools`. Leave the vendor daemon installed if other applications rely on it.
