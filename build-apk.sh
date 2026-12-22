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
"$BT/aapt2" compile --dir android/res -o build/scroll-resources.zip
"$BT/aapt2" link -I "$TOOLCHAIN/sdk/platforms/android-34/android.jar" \
  --manifest android/AndroidManifest.xml -o build/unsigned.apk build/scroll-resources.zip
(cd build/apk && zip -q ../unsigned.apk lib/arm64-v8a/libtush.so)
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
  --out tush-rust.apk build/aligned.apk
"$BT/apksigner" verify --verbose tush-rust.apk
ls -lh tush-rust.apk
