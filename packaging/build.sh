#!/bin/bash
# Builds everything a release offers into dist/: the .tar.gz, .deb and .rpm for
# this processor, and the source of the bundled RNNoise plugin.
# Run it on the oldest supported distro, because that sets the glibc floor.
# Needs cargo, cmake, g++, git and curl.
set -euo pipefail
cd "$(dirname "$0")/.."

# v1.22. A tag can move, a commit can't.
rnnoise_commit=0b8c03b368ca609247a0cb65b0c8eb651759dd69
nfpm_version=2.49.2
arch=$(uname -m)
case "$arch" in
    x86_64) export PKG_ARCH=amd64; nfpm_arch=x86_64
        nfpm_sha=494554fc9105c0bcea5c5e8e6cb9b4ac155ff5b22f27501c9e9e8d8803ca1c15 ;;
    aarch64) export PKG_ARCH=arm64; nfpm_arch=arm64
        nfpm_sha=c8fbda66464c76d0dff238ac6edbca5d818c14b333a10611f7dd9a492b7cefde ;;
    *) echo "No build for $arch" >&2; exit 1 ;;
esac
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
name="cardioid-v$VERSION-$arch-unknown-linux-gnu"
repo=$PWD
dist=$repo/dist
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
export VERSION
stage="$work/$name"
mkdir -p "$dist" "$stage/lib/cardioid" "$stage/assets" "$stage/packaging"

git init -q "$work/rnnoise"
git -C "$work/rnnoise" fetch -q --depth 1 https://github.com/werman/noise-suppression-for-voice "$rnnoise_commit"
git -C "$work/rnnoise" checkout -q FETCH_HEAD
# Static, because Fedora and Ubuntu don't install libatomic by default.
mkdir "$work/static"
ln -s "$(g++ -print-file-name=libatomic.a)" "$work/static/"
static="-static-libstdc++ -static-libgcc -L$work/static"
cmake -S "$work/rnnoise" -B "$work/build" -DCMAKE_BUILD_TYPE=Release -DBUILD_FOR_RELEASE=ON \
    -DBUILD_TESTS=OFF -DBUILD_VST_PLUGIN=OFF -DBUILD_VST3_PLUGIN=OFF -DBUILD_LV2_PLUGIN=OFF \
    -DBUILD_AU_PLUGIN=OFF -DBUILD_AUV3_PLUGIN=OFF \
    -DCMAKE_SHARED_LINKER_FLAGS="$static" -DCMAKE_MODULE_LINKER_FLAGS="$static" >/dev/null
cmake --build "$work/build" --target rnnoise_ladspa -j"$(nproc)" >/dev/null
lib="$stage/lib/cardioid"
cp "$work/build/bin/ladspa/librnnoise_ladspa.so" "$lib/"
cp "$work/rnnoise/LICENSE" "$lib/LICENSE.noise-suppression"
cp "$work/rnnoise/external/rnnoise/COPYING" "$lib/COPYING.rnnoise"
sed "s/@COMMIT@/$rnnoise_commit/" packaging/RNNOISE.txt > "$lib/RNNOISE.txt"
if [ "$arch" = x86_64 ]; then
    git -C "$work/rnnoise" archive --prefix=noise-suppression-for-voice/ FETCH_HEAD \
        | xz -T0 > "$dist/noise-suppression-for-voice-source.tar.xz"
fi

cargo build --release --locked
cp "${CARGO_TARGET_DIR:-target}/release/cardioid" install.sh README.md LICENSE "$stage/"
cp assets/cardioid.svg assets/cardioid-muted.svg "$stage/assets/"
cp packaging/cardioid.desktop "$stage/packaging/"
tar -C "$work" -czf "$dist/$name.tar.gz" "$name"

curl -fsSL -o "$work/nfpm.tar.gz" \
    "https://github.com/goreleaser/nfpm/releases/download/v$nfpm_version/nfpm_${nfpm_version}_Linux_$nfpm_arch.tar.gz"
echo "$nfpm_sha  $work/nfpm.tar.gz" | sha256sum -c --quiet
tar -C "$work" -xzf "$work/nfpm.tar.gz" nfpm
for format in deb rpm; do
    (cd "$stage" && "$work/nfpm" package -f "$repo/packaging/nfpm.yaml" -p "$format" -t "$dist/")
done
cd "$dist"
for file in *.tar.gz *.deb *.rpm; do sha256sum "$file" > "$file.sha256"; done
ls -l
