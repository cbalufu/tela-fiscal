# Android check

A one-screen app that signs a made-up receipt on a phone and compares its hash with the one a computer gets. It runs the whole engine: SQLite, numbering, the hash, and a signature from a key in the phone's own key store. Then it reads the receipt back from the file and deletes it.

The key stays until the app is uninstalled. It is only for this check, and ZIMRA doesn't know it.

It asks for no permissions, not even the internet, so it can't contact ZIMRA. It is not an app for issuing receipts.

## Run it

1. Open the latest [CI run](https://github.com/cbalufu/tela-fiscal/actions/workflows/ci.yml) on the phone, signed in to GitHub, and download `tela-check-debug.apk` from its artifacts.
2. Open the file, and let Android install it from the browser.
3. Turn on airplane mode, open **Tela check** and tap **Sign a receipt**.

It shows **PASSED** with the hash, signature and public key, or **FAILED** with the reason. Under **Key** it says where the key is:

- `STRONGBOX`: a separate security chip.
- `SECURE_HARDWARE`: the secure part of the main processor.
- `SOFTWARE`: Android itself, which is normal in an emulator.

Restart the phone and run it again. It has to say `kept from an earlier run`, with the same public key.

Each build is signed with a new test key, so uninstall the old one before installing another.

## Build it

Needs Linux, the Android SDK, NDK 28 or later, Gradle 9.6 or later, and Rust with the three Android targets in `build.sh`:

```
ANDROID_HOME=... ANDROID_NDK_LATEST_HOME=... ./build.sh
```

`./test.sh` then runs the check twice on a connected phone or an emulator, as CI does.
