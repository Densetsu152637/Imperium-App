# Android release signing

`build-signed.sh` builds the signed release APK. The release workflow (tags) and the dry run of
`phone.yml` call it. Nothing here holds a key.

Repository secrets: `IMPERIUM_ANDROID_KEYSTORE_B64` (the keystore, base64),
`IMPERIUM_ANDROID_KEYSTORE_PASSWORD`, `IMPERIUM_ANDROID_KEY_ALIAS`, `IMPERIUM_ANDROID_KEY_PASSWORD`.
Repository variable: `IMPERIUM_ANDROID_CERT_SHA256`, the SHA-256 digest of the signing certificate
(`keytool -list -v` prints it). A build signed with any other certificate fails.

Without the four secrets the release carries no APK; the desktop release is unaffected. The APK needs
Android 7.0 (API 24) or later. Store uploads (Play, TestFlight) are not built.
