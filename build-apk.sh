#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
export RUSTUP_HOME="$HOME/workspace/rust-toolchain/rustup"
export CARGO_HOME="$HOME/workspace/rust-toolchain/cargo"
export PATH="$CARGO_HOME/bin:$PATH"
NDK="$HOME/workspace/android-toolchain/ndk"
TOOLCHAIN="$HOME/workspace/android-toolchain"
BT="$TOOLCHAIN/sdk/build-tools/34.0.0"
export JAVA_HOME="$TOOLCHAIN/jdk"
export PATH="$JAVA_HOME/bin:$PATH"
CLANG="$NDK/toolchains/llvm/prebuilt/linux-x86_64/bin/aarch64-linux-android26-clang"
export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="$CLANG"
export CC_aarch64_linux_android="$CLANG"
export CXX_aarch64_linux_android="${CLANG}++"
export AR_aarch64_linux_android="$NDK/toolchains/llvm/prebuilt/linux-x86_64/bin/llvm-ar"
export RANLIB_aarch64_linux_android="$NDK/toolchains/llvm/prebuilt/linux-x86_64/bin/llvm-ranlib"
export ANDROID_HOME="$TOOLCHAIN/sdk"
export ANDROID_JAR="$TOOLCHAIN/sdk/platforms/android-34/android.jar"
cargo build --release --target aarch64-linux-android --lib
mkdir -p build/apk/lib/arm64-v8a signing
cp target/aarch64-linux-android/release/libtush.so build/apk/lib/arm64-v8a/
# Стрип символов: APK заметно меньше, динамические символы (shim) остаются.
"$NDK/toolchains/llvm/prebuilt/linux-x86_64/bin/llvm-strip" build/apk/lib/arm64-v8a/libtush.so
# Shim __hash_memory обязан остаться экспортированным, иначе краш при запуске.
"$NDK/toolchains/llvm/prebuilt/linux-x86_64/bin/llvm-nm" -D build/apk/lib/arm64-v8a/libtush.so \
  | grep -q _ZNSt6__ndk113__hash_memoryEPKvm
"$BT/aapt2" compile --dir android/res -o build/scroll-resources.zip
mkdir -p build/gen
"$BT/aapt2" link -I "$TOOLCHAIN/sdk/platforms/android-34/android.jar" \
  --manifest android/AndroidManifest.xml --java build/gen \
  -o build/unsigned.apk build/scroll-resources.zip
(cd build/apk && zip -q -0 ../unsigned.apk lib/arm64-v8a/libtush.so)
# Java-мост обновления (PackageInstaller): компиляция и dex в APK.
mkdir -p build/classes build/dex
find android/src build/gen -name '*.java' > build/sources.txt
javac -source 8 -target 8 -encoding UTF-8 \
  -bootclasspath "$TOOLCHAIN/sdk/platforms/android-34/android.jar" \
  -d build/classes @build/sources.txt
"$BT/d8" --lib "$TOOLCHAIN/sdk/platforms/android-34/android.jar" \
  --min-api 26 --output build/dex $(find build/classes -name '*.class')
(cd build/dex && zip -q ../unsigned.apk classes.dex)
"$BT/zipalign" -f 4 build/unsigned.apk build/aligned.apk
# Пароль подписи не в скрипте: signing/password.txt (chmod 600, не отправлять).
if [ ! -f signing/password.txt ]; then
  head -c 24 /dev/urandom | base64 | tr -d '\n' > signing/password.txt
  chmod 600 signing/password.txt
fi
PASS="$(cat signing/password.txt)"
if [ ! -f signing/tush-rust.keystore ]; then
  keytool -genkeypair -v -keystore signing/tush-rust.keystore -alias tush-rust \
    -keyalg RSA -keysize 2048 -validity 10000 \
    -storepass "$PASS" -keypass "$PASS" \
    -dname "CN=Tush Rust, O=Maxim, C=RU"
fi
"$BT/apksigner" sign --ks signing/tush-rust.keystore --ks-key-alias tush-rust \
  --ks-pass "pass:$PASS" --key-pass "pass:$PASS" \
  --out scroll-rust.apk build/aligned.apk
"$BT/apksigner" verify --verbose scroll-rust.apk
ls -lh scroll-rust.apk
