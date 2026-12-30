# Mini — OSminiAI Android companion

Floating Mini bubble + Team chat for your own OSminiAI PC, reached directly on the same Wi-Fi or over Tailscale when away.

## Pair
On the PC open OSminiAI → Team → Phone, then in the app **Scan QR Code** or paste the
`osmphone1.…` invite. Manual host (`http://100.x.x.x:7429`) + token is available for advanced users.

## Built-in Tailscale

Both switches default to off. Open Pair phone on the PC, enable built-in Tailscale
and sign in. In Mini setup, enable the matching switch and sign in with the same
account. Scan the updated QR code after the PC shows its Tailscale IP. No separate
Tailscale app is required. Switching off stops the node and preserves its sign-in.

Mini tries saved addresses and mDNS directly for up to 20 seconds. If enabled,
it then allows another 10 seconds to start its private userspace node and retry
only Tailscale addresses over authenticated loopback SOCKS5. DNS for this phase
goes through the node. A POST that might have gone out is never retried.
The PC helper forwards only the phone port to the local listener.

## Build

From this directory, use Go with automatic toolchain selection, gomobile and
gobind on PATH, JDK 17, the Android SDK and NDK. Example paths for this workspace
follow. The generated ARM64 and ARMv7 AAR is required before Gradle runs.

```sh
export JAVA_HOME=/var/tmp/mini-android-tools/jdk-17
export ANDROID_HOME=/var/tmp/android-sdk
export GRADLE_USER_HOME=/var/tmp/gradle-home
export ANDROID_NDK_HOME=$ANDROID_HOME/ndk/29.0.14206865
export PATH=$JAVA_HOME/bin:/var/tmp/vd121-tailnet/gobin:$PATH
../tailnet/build.sh
./gradlew testDebugUnitTest assembleDebug
```
APK: `app/build/outputs/apk/debug/app-debug.apk`

The build script also produces stripped Linux and Windows amd64 helpers under
`/var/tmp/osminiai-phone-connect-artifacts/tailnet` (override with `OUT_DIR`).
Place the matching `osminiai-tailnet` or `osminiai-tailnet.exe` beside OSminiAI,
or set `OSMINIAI_TAILNET_HELPER` to its full path. The generated sources JAR
is for development only.

## Layout (`app/src/main/java/org/osminiai/mini`)
| File | Role |
|---|---|
| `InviteParser`, `PairingConfig` | Invite decoding, LAN discovery and URL ordering, private prefs store |
| `TeamApi`, `TeamParser`, `TeamModels` | OkHttp client for `/api/team/*`, chat JSON → chronological feed |
| `MessageDiffTracker` | New-post detection for notifications (first poll seeds silently) |
| `VoiceController`, `MiniVoicePlayer` | PC Kokoro WAV (`/api/team/tts`) with Android TTS (en-GB) fallback |
| `MiniOverlayService`, `BubbleViews` | Foreground overlay bubble, drag/snap/dismiss, 10 s polling, notifications |
| `MainActivity` | Pairing, connection test, setup checklist, voice settings |
| `MiniChatActivity` | Team chat: filters, replies, speak, attachments, push-to-talk, send |
| `OwnerActivity`, `OwnerApi`, `OwnerModels`, `Documents` | Files tab (OpenDocument picker, upload, download/share), Approvals tab (paid/spend-guard warning, confirm dialog) and Agents tab (start/stop with confirmation) over the owner-only `/api/phone/...` endpoints |

## Release build

Set OSMINIAI_MINI_KEYSTORE (absolute keystore path), OSMINIAI_MINI_STORE_PASSWORD,
OSMINIAI_MINI_KEY_ALIAS and OSMINIAI_MINI_KEY_PASSWORD. Alternatively set
OSMINIAI_MINI_SIGNING_PROPS to an absolute path to a Java properties file outside
the repository with those same four keys. Environment values take precedence.
Keep credentials private. Run `./gradlew assembleRelease`. Missing credentials fail the build.

## Unsigned release APK from CI, signed afterwards with the Mini release key

The `unsigned Mini release APK` job in the `release-dry-run` workflow builds the Mini **release** APK without any signing key and uploads
it as the artifact `mini-unsigned-release-apk`. No signing secret is stored in
GitHub.

Sign that APK on a trusted machine that has the original Mini release key:

    OSMINIAI_MINI_KEYSTORE=/path/to/key OSMINIAI_MINI_KEY_ALIAS=alias \
    OSMINIAI_MINI_STORE_PASSWORD=... OSMINIAI_MINI_KEY_PASSWORD=... \
    scripts/sign-mini-release-apk.sh Mini-OSminiAI-companion-unsigned.apk

The script aligns and signs the APK with apksigner, then checks that the signing
certificate SHA-256 matches the published Mini 1.9.9 APK. If it does not match,
it refuses to write the output, because phones with 1.9.9 would reject an update
signed by a different key. It never prints passwords.

## Mini 1.9.18 on your phone

> **Already have Mini on your phone? Uninstall the old app once, install 1.9.18, then scan the pairing code again. This is a one-time step.**

Mini 1.9.18 is signed with a new signing key, so Android cannot install it over an older Mini.

## Mini signing key (for bot teams)

Mini 1.9.18 and later are signed with a new release key (RSA 4096, alias `osminiai-mini`).
Public certificate SHA-256: `307c81a6f339bf65d57294052df90989f7e29cfa4ca95fb1491e3d1029459da7` (also pinned in `android/mini-release-cert-sha256.txt`).

Where the key copies live (never commit or print them):

1. Shared bot computer: `/home/box/.secrets/osminiai-mini-signing/` (folder 700, files 600): `osminiai-mini-release.p12`, `signing.properties`, `cert-sha256.txt`.
2. Joe's PC, permanent backup: `C:\Users\jblac\OSminiAI-signing-backup\`, readable only by Joe's Windows user, with a README saying not to delete it.
3. GitHub Actions environment `mini-release` on `jblack541-sketch/osminiai`, limited to `v*` tags: secrets `OSMINIAI_MINI_KEYSTORE_BASE64`, `OSMINIAI_MINI_STORE_PASSWORD`, `OSMINIAI_MINI_KEY_ALIAS`, `OSMINIAI_MINI_KEY_PASSWORD`.

How to sign:

- Normal releases: pushing a `v*` tag runs `release.yml`, whose `android-mini` job builds the release APK, signs it with the environment secrets, checks the certificate against the pinned fingerprint, and attaches `Mini-OSminiAI-companion-v<version>.apk` to the GitHub release. A mismatch fails the release.
- By hand: download the `mini-unsigned-release-apk` artifact from the `release-dry-run` workflow, then run `OSMINIAI_MINI_SIGNING_PROPS=/home/box/.secrets/osminiai-mini-signing/signing.properties scripts/sign-mini-release-apk.sh Mini-OSminiAI-companion-unsigned.apk`. The script refuses to write output if the certificate does not match the pinned fingerprint.
