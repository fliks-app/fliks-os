#!/bin/bash
# Rebuilds helpers.dex and channels.apk: needs a JDK and the Android SDK in $ANDROID_HOME.
set -euo pipefail
cd "$(dirname "$0")"
sdk=${ANDROID_HOME:-$HOME/Android/Sdk}
android=$sdk/platforms/android-34/android.jar
tools=$sdk/build-tools/35.0.0
out=$(mktemp -d)
trap 'rm -rf "$out"' EXIT
javac --release 11 -nowarn -cp "$android" -d "$out" Apps.java Home.java hidden/android/app/*.java
"$tools/d8" --release --min-api 25 --output "$out" "$out"/*.class
mv "$out/classes.dex" helpers.dex

# The key is thrown away: the app never stays on a TV, so nothing has to match it later.
app=$out/app
mkdir "$app"
javac --release 11 -nowarn -cp "$android" -d "$app" channels/Channels.java
"$tools/d8" --release --min-api 25 --lib "$android" --output "$app" "$app"/media/fliks/channels/*.class
"$tools/aapt2" link -o "$app/bare.apk" -I "$android" --manifest channels/AndroidManifest.xml
(cd "$app" && zip -qX bare.apk classes.dex)
"$tools/zipalign" -f 4 "$app/bare.apk" "$app/channels.apk"
keytool -genkeypair -keystore "$app/key" -storepass throwaway -alias key -keyalg EC -validity 10000 -dname CN=fliks
"$tools/apksigner" sign --v1-signing-enabled false --ks "$app/key" --ks-pass pass:throwaway "$app/channels.apk"
mv "$app/channels.apk" channels.apk
