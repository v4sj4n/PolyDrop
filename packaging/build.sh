#!/usr/bin/env bash
# Builds PolyDrop and packs it for this processor, into dist/:
# tar.xz, AppImage, deb, rpm and an Arch Linux package.
#
# The programs need at least the glibc, GTK and Qt they were built with, so
# releases are built on Ubuntu 24.04. See .github/workflows/package.yml.
set -euo pipefail
umask 022
cd "$(dirname "$0")/.."

version=$(sed -n '/^\[workspace.package\]/,/^\[/s/^version = "\(.*\)"/\1/p' Cargo.toml)
case $(uname -m) in
x86_64)
    arch=amd64 nfpm_arch=x86_64
    nfpm_sum=494554fc9105c0bcea5c5e8e6cb9b4ac155ff5b22f27501c9e9e8d8803ca1c15
    tool_sum=ed4ce84f0d9caff66f50bcca6ff6f35aae54ce8135408b3fa33abfc3cb384eb0
    runtime_sum=2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d
    ;;
aarch64)
    arch=arm64 nfpm_arch=arm64
    nfpm_sum=c8fbda66464c76d0dff238ac6edbca5d818c14b333a10611f7dd9a492b7cefde
    tool_sum=f0837e7448a0c1e4e650a93bb3e85802546e60654ef287576f46c71c126a9158
    runtime_sum=00cbdfcf917cc6c0ff6d3347d59e0ca1f7f45a6df1a428a0d6d8a78664d87444
    ;;
*) echo "no packages for $(uname -m)" >&2; exit 1 ;;
esac
machine=$(uname -m)
name=PolyDrop-$version-$machine

cargo build --release --locked
cargo build --release --locked -p polydrop-gtk -p polydrop-kde
built=${CARGO_TARGET_DIR:-target}/release

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p dist
rm -f dist/PolyDrop-*"$machine"* dist/polydrop[_-]*"$arch"* dist/polydrop[_-]*"$machine"*

fetch() { # URL SHA256 FILE
    curl -fsSL --retry 3 -o "$3" "$1"
    echo "$2  $3" | sha256sum --check --quiet
}
fetch "https://github.com/goreleaser/nfpm/releases/download/v2.49.2/nfpm_2.49.2_Linux_$nfpm_arch.tar.gz" \
    "$nfpm_sum" "$work/nfpm.tar.gz"
tar -xzf "$work/nfpm.tar.gz" -C "$work" nfpm
fetch "https://github.com/AppImage/appimagetool/releases/download/1.9.1/appimagetool-$machine.AppImage" \
    "$tool_sum" "$work/appimagetool"
fetch "https://github.com/AppImage/type2-runtime/releases/download/20251108/runtime-$machine" \
    "$runtime_sum" "$work/runtime"
chmod +x "$work/appimagetool"

# What every package installs.
root=$work/$name
put() { install -Dm"$1" "$2" "$root/usr/$3"; }
for program in polydropd polydrop polydrop-ui polydrop-gtk polydrop-kde; do
    install -Dsm755 "$built/$program" "$root/usr/bin/$program"
done
put 755 packaging/polydrop-app bin/polydrop-app
put 644 packaging/io.github.v4sj4n.PolyDrop.service share/dbus-1/services/io.github.v4sj4n.PolyDrop.service
put 644 packaging/polydropd.service lib/systemd/user/polydropd.service
put 755 packaging/polydrop-channel-scan lib/polydrop/polydrop-channel-scan
put 644 packaging/io.github.v4sj4n.PolyDrop.ChannelScan.policy \
    share/polkit-1/actions/io.github.v4sj4n.PolyDrop.ChannelScan.policy
if [[ $machine == aarch64 ]]; then # AirDrop needs an Apple Silicon Mac
    put 755 packaging/polydrop-radio-off lib/polydrop/polydrop-radio-off
    put 755 packaging/polydrop-radio-share lib/polydrop/polydrop-radio-share
    put 644 packaging/io.github.v4sj4n.PolyDrop.policy share/polkit-1/actions/io.github.v4sj4n.PolyDrop.policy
fi
for icon in scalable/apps/PolyDrop.svg symbolic/apps/PolyDrop-symbolic.svg; do
    put 644 "packaging/icons/hicolor/$icon" "share/icons/hicolor/$icon"
done
put 644 LICENSE share/licenses/polydrop/LICENSE
put 644 crates/polydropd/LICENSE-owly share/licenses/polydrop/LICENSE-owly
# One launcher. The other two only give the native windows their icon.
put 644 packaging/PolyDrop.desktop share/applications/PolyDrop.desktop
sed -i 's/^Exec=.*/Exec=polydrop-app/' "$root/usr/share/applications/PolyDrop.desktop"
for app in Gtk Kde; do
    put 644 "packaging/io.github.v4sj4n.PolyDrop.$app.desktop" \
        "share/applications/io.github.v4sj4n.PolyDrop.$app.desktop"
    echo NoDisplay=true >>"$root/usr/share/applications/io.github.v4sj4n.PolyDrop.$app.desktop"
done

# deb, rpm and Arch. Files by name, so that no package claims /usr/bin itself.
{
    sed "s/@VERSION@/$version/; s/@ARCH@/$arch/" packaging/nfpm.yaml
    find "$root/usr" -type f -printf '%m %P\n' | sort -k2 | while read -r mode file; do
        printf '  - src: "%s"\n    dst: "/usr/%s"\n    file_info: { mode: 0%s, owner: root, group: root }\n' \
            "$root/usr/$file" "$file" "$mode"
    done
} >"$work/nfpm.yaml"
for kind in deb rpm archlinux; do
    "$work/nfpm" package --config "$work/nfpm.yaml" --packager "$kind" --target dist/
done

# tar.xz
cp README.md "$root/"
tar -C "$work" --owner=0 --group=0 --sort=name -cJf "dist/$name.tar.xz" "$name"

# AppImage, with the app that needs neither GTK nor Qt. The libraries are the
# ones that some desktops lack.
image=$work/AppDir
mkdir -p "$image/usr/lib"
for file in bin/polydropd bin/polydrop bin/polydrop-ui share/icons share/licenses; do
    mkdir -p "$image/usr/$(dirname "$file")"
    cp -r "$root/usr/$file" "$image/usr/$file"
done
for library in libxkbcommon.so.0 libxkbcommon-x11.so.0 libxcb-xkb.so.1; do
    path=$(ldd "$built/polydrop-ui" | awk -v l="$library" '$1 == l { print $3 }')
    [[ -z $path ]] || cp -L "$path" "$image/usr/lib/"
done
install -m755 packaging/AppRun "$image/AppRun"
cp packaging/PolyDrop.desktop packaging/icons/hicolor/scalable/apps/PolyDrop.svg "$image/"
ARCH=$machine VERSION=$version "$work/appimagetool" --appimage-extract-and-run --no-appstream \
    --runtime-file "$work/runtime" "$image" "dist/$name.AppImage"

ls -l dist
