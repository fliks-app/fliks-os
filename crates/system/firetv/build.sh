#!/bin/bash
# Rebuilds helpers.dex from Apps.java and Home.java: needs a JDK and the Android SDK in $ANDROID_HOME.
set -euo pipefail
cd "$(dirname "$0")"
sdk=${ANDROID_HOME:-$HOME/Android/Sdk}
out=$(mktemp -d)
trap 'rm -rf "$out"' EXIT
javac --release 11 -nowarn -cp "$sdk/platforms/android-34/android.jar" -d "$out" Apps.java Home.java hidden/android/app/*.java
"$sdk/build-tools/35.0.0/d8" --release --min-api 25 --output "$out" "$out"/*.class
mv "$out/classes.dex" helpers.dex
