# Mini — OSminiAI Android companion

Floating Mini bubble + Team chat for your own OSminiAI PC, reached directly on the same Wi-Fi or over Tailscale when away.

## Pair
On the PC open OSminiAI → Team → Phone, then in the app **Scan QR Code** or paste the
`osmphone1.…` invite. Manual host (`http://100.x.x.x:7429`) + token is available for advanced users.

## Build
```sh
export JAVA_HOME=/var/tmp/mini-android-tools/jdk-17
export ANDROID_HOME=/var/tmp/android-sdk
export GRADLE_USER_HOME=/var/tmp/gradle-home
./gradlew testDebugUnitTest assembleDebug
```
APK: `app/build/outputs/apk/debug/app-debug.apk`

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

## Release build

Set OSMINIAI_MINI_KEYSTORE (absolute keystore path), OSMINIAI_MINI_STORE_PASSWORD,
OSMINIAI_MINI_KEY_ALIAS and OSMINIAI_MINI_KEY_PASSWORD. Alternatively set
OSMINIAI_MINI_SIGNING_PROPS to an absolute path to a Java properties file outside
the repository with those same four keys. Environment values take precedence.
Keep credentials private. Run `./gradlew assembleRelease`. Missing credentials fail the build.
