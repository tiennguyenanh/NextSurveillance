#!/bin/bash
# Build the .spk (needs: rust with the musl target, tar, xz). An argument replaces the build number, which is the date.
set -euo pipefail
cd "$(dirname "$0")"
V=$(sed -n 's/^version = "\(.*\)"/\1/p' recorder/Cargo.toml | head -1); B=${1:-$(date +%m%d)}
(cd recorder && RUSTFLAGS="--remap-path-prefix=$HOME=/build --remap-path-prefix=$PWD=/src" cargo build -q --release --target x86_64-unknown-linux-musl)
T=$(mktemp -d); trap 'rm -rf "$T"' EXIT
./detector/build.sh
[ -x vendor/ffmpeg/ffmpeg ] || bash vendor/ffmpeg/build.sh
mkdir -p "$T/pkg/bin" "$T/pkg/lib" "$T/pkg/models" "$T/spk" dist
install -m755 vendor/mtx/mediamtx vendor/ffmpeg/ffmpeg "$T/pkg/bin/"
install -m755 recorder/target/x86_64-unknown-linux-musl/release/nextsurv "$T/pkg/bin/nextsurv"
install -m755 detector/target/release/nextsurv-detect "$T/pkg/bin/nextsurv-detect"
install -m644 "$(readlink -f vendor/ort/lib/libonnxruntime.so)" "$T/pkg/lib/libonnxruntime.so"
install -m644 vendor/models/rfdetr_nano.onnx vendor/models/yolox_tiny.onnx vendor/models/sample.bin "$T/pkg/models/"
mkdir "$T/pkg/lib/gpu"; install -m644 vendor/gpu/* "$T/pkg/lib/gpu/"
cp -r spk/ui licenses LICENSE "$T/pkg/"
tar -C "$T/pkg" --owner=0 --group=0 --sort=name -cJf "$T/spk/package.tgz" .
sed -e "s/@VERSION@/$V-$B/" -e "s/@SIZE@/$(du -sk "$T/pkg" | cut -f1)/" -e "s/@MD5@/$(md5sum "$T/spk/package.tgz" | cut -d' ' -f1)/" spk/INFO.in > "$T/spk/INFO"
cp -r spk/scripts spk/conf spk/PACKAGE_ICON.PNG spk/PACKAGE_ICON_256.PNG LICENSE "$T/spk/"
O=dist/NextSurveillance-x86_64-$V-$B.spk
tar -C "$T/spk" --owner=0 --group=0 -cf "$O" INFO package.tgz scripts conf PACKAGE_ICON.PNG PACKAGE_ICON_256.PNG LICENSE
ls -l "$O"; sha256sum "$O"
