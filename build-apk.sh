#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
# Require an existing signer before starting any build. Never rotate or create one
# implicitly: a different signer cannot update an existing Scroll installation.
KS="${SCROLL_KEYSTORE:-$PWD/signing/tush-rust.keystore}"
STORE_PASS="${SCROLL_STORE_PASS_FILE:-$PWD/signing/password.txt}"
KEY_PASS="${SCROLL_KEY_PASS_FILE:-$STORE_PASS}"
ALIAS="${SCROLL_KEY_ALIAS:-tush-rust}"
for f in "$KS" "$STORE_PASS" "$KEY_PASS"; do
  if [[ ! -f "$f" || ! -r "$f" || ! -s "$f" ]]; then
    printf '%s\n' 'Signing inputs are missing. Provide the existing Scroll keystore and passphrase-file paths; no key was generated.' >&2
    exit 2
  fi
done
# Prefer the calling builder's SDK/toolchain; retain the historical layout as fallback.
TOOLCHAIN="${SCROLL_TOOLCHAIN:-$HOME/workspace/android-toolchain}"
export ANDROID_HOME="${ANDROID_HOME:-${ANDROID_SDK_ROOT:-$TOOLCHAIN/sdk}}"
NDK="${ANDROID_NDK_ROOT:-${ANDROID_NDK_HOME:-$TOOLCHAIN/ndk}}"
BT="${SCROLL_BUILD_TOOLS:-$ANDROID_HOME/build-tools/34.0.0}"
if [[ -z "${CARGO_HOME:-}" && -d "$HOME/workspace/rust-toolchain/cargo" ]]; then
  export CARGO_HOME="$HOME/workspace/rust-toolchain/cargo"
fi
if [[ -z "${RUSTUP_HOME:-}" && -d "$HOME/workspace/rust-toolchain/rustup" ]]; then
  export RUSTUP_HOME="$HOME/workspace/rust-toolchain/rustup"
fi
if [[ -z "${JAVA_HOME:-}" && -d "$TOOLCHAIN/jdk" ]]; then export JAVA_HOME="$TOOLCHAIN/jdk"; fi
export PATH="${JAVA_HOME:+$JAVA_HOME/bin:}${CARGO_HOME:+$CARGO_HOME/bin:}$PATH"
CLANG="$NDK/toolchains/llvm/prebuilt/linux-x86_64/bin/aarch64-linux-android26-clang"
export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="$CLANG"
export CC_aarch64_linux_android="$CLANG"
export CXX_aarch64_linux_android="${CLANG}++"
export AR_aarch64_linux_android="$NDK/toolchains/llvm/prebuilt/linux-x86_64/bin/llvm-ar"
export RANLIB_aarch64_linux_android="$NDK/toolchains/llvm/prebuilt/linux-x86_64/bin/llvm-ranlib"
export ANDROID_JAR="$ANDROID_HOME/platforms/android-34/android.jar"
cargo build --locked --release --target aarch64-linux-android --lib
mkdir -p build/apk/lib/arm64-v8a
cp "${CARGO_TARGET_DIR:-target}/aarch64-linux-android/release/libtush.so" build/apk/lib/arm64-v8a/
# Стрип символов: APK заметно меньше, динамические символы (shim) остаются.
"$NDK/toolchains/llvm/prebuilt/linux-x86_64/bin/llvm-strip" build/apk/lib/arm64-v8a/libtush.so
# Shim __hash_memory обязан остаться экспортированным, иначе краш при запуске.
"$NDK/toolchains/llvm/prebuilt/linux-x86_64/bin/llvm-nm" -D build/apk/lib/arm64-v8a/libtush.so \
  | grep _ZNSt6__ndk113__hash_memoryEPKvm > /dev/null
"$BT/aapt2" compile --dir android/res -o build/scroll-resources.zip
mkdir -p build/gen
"$BT/aapt2" link -I "$ANDROID_JAR" \
  --manifest android/AndroidManifest.xml --java build/gen \
  -o build/unsigned.apk build/scroll-resources.zip
(cd build/apk && zip -q -0 ../unsigned.apk lib/arm64-v8a/libtush.so)
# Java-мост обновления (PackageInstaller): компиляция и dex в APK.
mkdir -p build/classes build/dex
find android/src build/gen -name '*.java' > build/sources.txt
javac -source 8 -target 8 -encoding UTF-8 \
  -bootclasspath "$ANDROID_JAR" \
  -d build/classes @build/sources.txt
"$BT/d8" --lib "$ANDROID_JAR" \
  --min-api 26 --output build/dex $(find build/classes -name '*.class')
(cd build/dex && zip -q ../unsigned.apk classes.dex)
"$BT/zipalign" -f 4 build/unsigned.apk build/aligned.apk
"$BT/apksigner" sign --ks "$KS" --ks-key-alias "$ALIAS" \
  --ks-pass "file:$STORE_PASS" --key-pass "file:$KEY_PASS" \
  --out scroll-rust.apk build/aligned.apk
"$BT/apksigner" verify --verbose --print-certs scroll-rust.apk
ls -lh scroll-rust.apk
