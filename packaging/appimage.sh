#!/usr/bin/env bash
# Builds and packages Ochre for Linux (x86-64) as an AppImage.
#
#   packaging/appimage.sh [--skip-build] [--no-web | --web DIR]
#
# Writes dist/ochre-<version>-linux-x86_64.AppImage, its .zsync file (what AppImage update tools
# read) and dist/SHA256SUMS. Inside are the program, the browser client (dev/web-build.sh, in web/
# beside it), the bundled skill and the licenses. Build on the oldest system it should run on: the
# program needs the glibc it was built with or a newer one, and releases use Ubuntu 22.04 (2.35).
#
# Needs what a normal build needs, plus curl, file, desktop-file-utils, appstream and zsync; the browser
# client needs the wasm32-unknown-unknown target and the wasm-bindgen CLI of Cargo.lock's version
# (--web takes a release build of it made elsewhere, --no-web packages without it). Honours
# CARGO_TARGET_DIR; JOBS limits cargo.
set -euo pipefail
usage() { sed -n '2,/^set /{/^set /d;s/^# \{0,1\}//;p}' "${BASH_SOURCE[0]}"; }
if [[ ${1-} == -h || ${1-} == --help ]]; then usage; exit; fi
here=$PWD
cd "$(dirname "${BASH_SOURCE[0]}")/.."

# The two AppImage tools, pinned: their "continuous" builds change under the same address.
appimagetool_url=https://github.com/AppImage/appimagetool/releases/download/1.9.1/appimagetool-x86_64.AppImage
appimagetool_sha=ed4ce84f0d9caff66f50bcca6ff6f35aae54ce8135408b3fa33abfc3cb384eb0
runtime_url=https://github.com/AppImage/type2-runtime/releases/download/20251108/runtime-x86_64
runtime_sha=2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d

build=true
web=true
webdir=
while (($#)); do
    case "$1" in
        --skip-build) build=false ;; # reuse the release builds already there
        --no-web) web=false ;;
        --web) webdir=$(cd "$here" && realpath "${2:?--web needs a directory}"); shift ;; # a finished dev/web-build.sh folder
        *) echo "unknown option: $1" >&2; exit 2 ;;
    esac
    shift
done
die() { echo "appimage.sh: $*" >&2; exit 1; }

for tool in cargo python3 curl file desktop-file-validate appstreamcli zsyncmake; do
    command -v "$tool" >/dev/null || die "$tool is missing"
done
meta=$(cargo metadata --no-deps --format-version 1)
version=$(python3 -c 'import json,sys; print(next(p["version"] for p in json.load(sys.stdin)["packages"] if p["name"]=="ochre"))' <<<"$meta")
target=$(python3 -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])' <<<"$meta")
webout=${webdir:-$target/ochre-web-release}
jobs=${JOBS:-$(nproc)}
id=codes.ochre.desktop
name=ochre-$version-linux-x86_64.AppImage
mkdir -p dist

# What the browser build lacks is said before the long native build, not after it.
if $build && $web && [[ -z $webdir ]]; then
    JOBS=$jobs bash dev/web-build.sh --out "$webout"
fi
if $web && [[ $(cat "$webout/version.txt" 2>/dev/null) != "$version" ]]; then
    die "$webout does not hold a build of version $version (run without --skip-build or --web, or pass --no-web)"
fi
if $build; then
    # What the linker finds first: the C++ library to link in, since systems differ in its version,
    # and stand-ins for the two system libraries a server may not have.
    libs=$target/appimage-libs
    rm -rf "$libs"
    mkdir -p "$libs"
    ln -s "$(realpath "$(gcc -print-file-name=libstdc++.a)")" "$libs/libstdc++.a"
    # ALSA's callers take a negative number for an error (-2 is "no such file"), xkbcommon's NULL.
    python3 packaging/linux/lazy-lib.py asound libasound.so.2 -2 "$libs"
    python3 packaging/linux/lazy-lib.py xkbcommon libxkbcommon.so.0 0 "$libs"
    # The speech library would use every instruction this machine has and crash on an older one;
    # without this it asks for AVX2.
    export GGML_NATIVE=OFF
    # Panic messages and C's assertions carry source paths; keep the builder's folders out of the
    # program. The last match counts, and the target folder may lie in the repository.
    flags=()
    for map in "$HOME=/home" "${CARGO_HOME:-$HOME/.cargo}=/cargo" "$PWD=/ochre" "$target=/target"; do
        flags+=("--remap-path-prefix=$map")
        CFLAGS="${CFLAGS-} -ffile-prefix-map=$map"
        CXXFLAGS="${CXXFLAGS-} -ffile-prefix-map=$map"
    done
    export CFLAGS CXXFLAGS
    CARGO_ENCODED_RUSTFLAGS=$(IFS=$'\x1f'; printf '%s' "${flags[*]}") \
        cargo rustc --release -p ochre --bin ochre -j "$jobs" -- -L "native=$libs"
fi

fetch() { # url sha file: kept in the target folder between builds
    [[ -f $3 ]] && sha256sum --quiet -c <<<"$2  $3" 2>/dev/null && return
    curl -fsSL --retry 3 -o "$3.part" "$1"
    sha256sum --quiet -c <<<"$2  $3.part" || die "$1 is not the file it was"
    mv "$3.part" "$3"
}
tools=$target/appimage-tools
mkdir -p "$tools"
fetch "$appimagetool_url" "$appimagetool_sha" "$tools/appimagetool"
fetch "$runtime_url" "$runtime_sha" "$tools/runtime"
chmod +x "$tools/appimagetool"

app=dist/Ochre.AppDir
rm -rf "$app"
install -Dm755 -t "$app/usr/bin" "$target/release/ochre"
ln -s ochre "$app/usr/bin/ochre-app" # the program goes by the name it was started with
install -m755 packaging/linux/AppRun "$app/AppRun"
if $web; then cp -r "$webout" "$app/usr/bin/web"; fi
install -Dm644 -t "$app/usr/share/ochre/skills/ochre" skills/ochre/SKILL.md
install -Dm644 -t "$app/usr/share/doc/ochre" LICENSE NOTICE
install -Dm644 -t "$app/usr/share/applications" "packaging/linux/$id.desktop"

epoch=$(git log -1 --format=%ct 2>/dev/null || date +%s)
install -d "$app/usr/share/metainfo"
sed -e "s/@VERSION@/$version/" -e "s/@DATE@/$(date -u -d "@$epoch" +%F)/" "packaging/linux/$id.appdata.xml" \
    >"$app/usr/share/metainfo/$id.appdata.xml"

icons=$app/usr/share/icons/hicolor
install -Dm644 crates/ochre/assets/ochre.svg "$icons/scalable/apps/$id.svg"
install -Dm644 dev/web/icons/icon-512.png "$icons/512x512/apps/$id.png"
# The frames of the Windows icon are PNG files, drawn for each size by make_icon.py.
python3 - crates/ochre/assets/ochre.ico "$icons" "$id" <<'PY'
import pathlib, struct, sys
data = pathlib.Path(sys.argv[1]).read_bytes()
for i in range(struct.unpack_from("<H", data, 4)[0]):
    size, at = struct.unpack_from("<II", data, 6 + 16 * i + 8)
    png = data[at : at + size]
    assert png.startswith(b"\x89PNG"), "ochre.ico holds a frame that is not PNG"
    px = struct.unpack_from(">I", png, 16)[0]
    out = pathlib.Path(sys.argv[2], f"{px}x{px}", "apps", sys.argv[3] + ".png")
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_bytes(png)
PY
ln -s "usr/share/applications/$id.desktop" "$app/$id.desktop"
ln -s "usr/share/icons/hicolor/256x256/apps/$id.png" "$app/$id.png"
ln -s "$id.png" "$app/.DirIcon"

desktop-file-validate "$app/usr/share/applications/$id.desktop"
appstreamcli validate --no-net "$app/usr/share/metainfo/$id.appdata.xml"

# Everything beyond glibc and libgcc_s is linked in or loaded when it is used. Another entry here
# would stop Ochre from starting on a system without that library.
needed=$(readelf -d "$app/usr/bin/ochre" | sed -n 's/.*(NEEDED).*\[\(.*\)\]/\1/p' | sort -u)
extra=$(grep -vxE 'lib(c|m|dl|rt|pthread|gcc_s)\.so\.[0-9]+|ld-linux-x86-64\.so\.2' <<<"$needed" || true)
[[ -z $extra ]] || die "the program needs libraries that are not on every system: ${extra//$'\n'/, }"

rm -f "dist/$name" "dist/$name.zsync"
# appimagetool is an AppImage itself; unpacking it needs no FUSE. It writes the .zsync file into
# the current folder.
# A prerelease follows prereleases too; a release only releases.
channel=latest
[[ $version != *-* ]] || channel=latest-all
(
    cd dist
    APPIMAGE_EXTRACT_AND_RUN=1 ARCH=x86_64 VERSION=$version SOURCE_DATE_EPOCH=$epoch \
        "$tools/appimagetool" --no-appstream --runtime-file "$tools/runtime" --comp zstd --mksquashfs-opt -processors --mksquashfs-opt "$jobs" \
        --mksquashfs-opt -Xcompression-level --mksquashfs-opt 19 \
        --updateinformation "gh-releases-zsync|lasatre|ochre|$channel|ochre-*-linux-x86_64.AppImage.zsync" \
        Ochre.AppDir "$name"
    [[ -f $name.zsync ]] || { echo "appimagetool wrote no $name.zsync" >&2; exit 1; }
    sha256sum "$name" "$name.zsync" >SHA256SUMS
)
echo "Wrote dist/$name ($(stat -c %s "dist/$name") bytes)"
