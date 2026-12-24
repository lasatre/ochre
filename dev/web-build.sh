#!/usr/bin/env bash
# Builds the browser client (crates/ochre-web) into a static folder the host serves
# (`ochre serve --web-dir`). Modelled on rune's scripts/web-build.sh.
#   dev/web-build.sh [--out DIR] [--dev] [--opt] [--features LIST]
# Output goes to DIR (default <target dir>/ochre-web), cargo output to the workspace target dir
# (.cargo/config.toml). Prints the raw and gzip size of the wasm.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/.." && pwd)
out=
dev=false
opt=false
features=
while (($#)); do
    case "$1" in
        --out) out=${2:?--out needs a directory}; shift 2 ;;
        --dev) dev=true; shift ;;
        --opt) opt=true; shift ;;
        --features) features=${2:?--features needs a list}; shift 2 ;;
        -h|--help) echo "usage: web-build.sh [--out DIR] [--dev] [--opt] [--features LIST]"; exit 0 ;;
        *) echo "unknown option: $1" >&2; exit 2 ;;
    esac
done
cd "$root"
python=${PYTHON:-$(command -v python3 || command -v python)}
export CARGO_INCREMENTAL=0
cargo=${CARGO:-$(rustup which cargo 2>/dev/null || command -v cargo)}
if [[ -z ${RUSTUP_TOOLCHAIN:-} ]] && toolchain=$(rustup show active-toolchain 2>/dev/null); then
    export RUSTUP_TOOLCHAIN=${toolchain%% *}
fi
target=$("$cargo" metadata --format-version 1 --no-deps | "$python" -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])')
[[ -n $out ]] || out="$target/ochre-web"
mkdir -p "$out"
version=$("$python" -c 'import tomllib; print(next(p["version"] for p in tomllib.load(open("Cargo.lock","rb"))["package"] if p["name"]=="wasm-bindgen"))')
if ! command -v wasm-bindgen >/dev/null || [[ $(wasm-bindgen --version) != "wasm-bindgen $version" ]]; then
    echo "Install the matching CLI: cargo install wasm-bindgen-cli --version $version --locked" >&2
    exit 2
fi
feature_args=()
[[ -n $features ]] && feature_args=(--features "$features")
if $dev; then
    profile=web-dev
    build=(--profile web-dev --config 'profile.web-dev.inherits="dev"' --config 'profile.web-dev.debug=0'
        --config 'profile.web-dev.package."*".opt-level=1')
    opt=false
else
    profile=release
    build=(--release)
    export CARGO_PROFILE_RELEASE_OPT_LEVEL=${CARGO_PROFILE_RELEASE_OPT_LEVEL:-s} \
        CARGO_PROFILE_RELEASE_LTO=${CARGO_PROFILE_RELEASE_LTO:-thin} CARGO_PROFILE_RELEASE_CODEGEN_UNITS=1 \
        CARGO_PROFILE_RELEASE_DEBUG=0 CARGO_PROFILE_RELEASE_STRIP=debuginfo
    # Panic messages carry source paths; keep the builder's home folder out of a wasm served to others.
    # rustc sees Windows paths, not Git Bash's /c/Users/...; encoded, so a space survives.
    native() { if command -v cygpath >/dev/null; then cygpath -w "$1"; else printf '%s' "$1"; fi; }
    flags=("--remap-path-prefix=$(native "$HOME")=/home"
        "--remap-path-prefix=$(native "${CARGO_HOME:-$HOME/.cargo}")=/cargo"
        "--remap-path-prefix=$(native "$root")=/ochre")
    read -ra given <<<"${RUSTFLAGS:-}"
    CARGO_ENCODED_RUSTFLAGS=$(printf '%s\x1f' ${given[@]+"${given[@]}"} "${flags[@]}")
    export CARGO_ENCODED_RUSTFLAGS=${CARGO_ENCODED_RUSTFLAGS%$'\x1f'}
fi
start=$SECONDS
"$cargo" build -p ochre-web --lib --target wasm32-unknown-unknown -j "${JOBS:-4}" "${build[@]}" ${feature_args[@]+"${feature_args[@]}"}
artifact="$target/wasm32-unknown-unknown/$profile/ochre_web.wasm"
[[ -f $artifact ]] || { echo "missing $artifact" >&2; exit 1; }

stage="$out/.next"
rm -rf "$stage"
mkdir -p "$stage"
bindgen=(--target web --no-typescript --out-dir "$stage" --out-name app)
$dev || bindgen+=(--remove-name-section)
wasm-bindgen "${bindgen[@]}" "$artifact"
if $opt; then
    if command -v wasm-opt >/dev/null; then
        wasm-opt -Oz --enable-bulk-memory --enable-nontrapping-float-to-int --enable-sign-ext \
            --enable-reference-types --enable-exception-handling \
            "$stage/app_bg.wasm" -o "$stage/app_bg.opt.wasm"
        mv "$stage/app_bg.opt.wasm" "$stage/app_bg.wasm"
    else
        echo "wasm-opt is not installed; skipping --opt" >&2
    fi
fi
# rune fetches the full Inter faces from beside app.js once the first frame is up.
rune_dir=$("$cargo" metadata --format-version 1 --filter-platform wasm32-unknown-unknown |
    "$python" -c 'import json,sys; print(next(p["manifest_path"] for p in json.load(sys.stdin)["packages"] if p["name"]=="rune"))')
for face in Inter-Regular.ttf Inter-Medium.ttf Inter-SemiBold.ttf; do
    cp "$(dirname "$rune_dir")/assets/web/$face" "$stage/"
done
# The host serves only files of its own version (ochre-host `web::locate`).
"$cargo" metadata --format-version 1 --no-deps |
    "$python" -c 'import json,sys; print(next(p["version"] for p in json.load(sys.stdin)["packages"] if p["name"]=="ochre-web"))' \
    >"$stage/version.txt"
cp "$here"/web/{index.html,loader.js,store.js,sw.js,manifest.webmanifest} "$stage/"
cp -r "$here/web/icons" "$stage/"
# The notices' sounds, the desktop's own files.
mkdir -p "$stage/cues"
for cue in completion input; do
    cp "$root/crates/ochre-ui/assets/sounds/notification-$cue.mp3" "$stage/cues/$cue.mp3"
done


# A content hash in the wasm's name makes it cacheable for good; app.js names it.
"$python" - "$stage" <<'PY'
import gzip, hashlib, json, pathlib, sys
stage = pathlib.Path(sys.argv[1])
wasm = stage / "app_bg.wasm"
data = wasm.read_bytes()
name = "app_bg." + hashlib.sha256(data).hexdigest()[:12] + ".wasm"
wasm.rename(stage / name)
js = stage / "app.js"
text = js.read_text(encoding="utf-8")
assert "app_bg.wasm" in text
js.write_text(text.replace("app_bg.wasm", name), encoding="utf-8", newline="\n")
# The build's id names its files in the page, the service worker's cache and the records a page
# keeps: another build reads none of them.
files = sorted(p for p in stage.rglob("*") if p.is_file())
digest = hashlib.sha256()
for path in files:
    digest.update(path.relative_to(stage).as_posix().encode() + b"\0" + path.read_bytes())
build = digest.hexdigest()[:12]
versioned = {"app.js", "loader.js", "store.js"}
served = ["/"]
for path in files:
    served_as = path.relative_to(stage).as_posix()
    if served_as not in ("index.html", "sw.js"):
        served.append("/app/" + served_as + (f"?v={build}" if served_as in versioned else ""))
for page in ("index.html", "loader.js", "sw.js"):
    text = (stage / page).read_text(encoding="utf-8")
    assert "__BUILD__" in text
    text = text.replace("__BUILD__", build).replace("__FILES__", json.dumps(served))
    (stage / page).write_text(text, encoding="utf-8", newline="\n")
for path in sorted(stage.rglob("*")):
    if path.suffix in (".wasm", ".js", ".ttf", ".html") and path.is_file():
        path.with_name(path.name + ".gz").write_bytes(gzip.compress(path.read_bytes(), 9, mtime=0))
print(f"{name}: {len(data):,} bytes raw, {len(gzip.compress(data, 9, mtime=0)):,} bytes gzip")
total = sum(p.stat().st_size for p in stage.rglob("*") if p.is_file() and p.suffix != ".gz")
gz = sum(p.stat().st_size for p in stage.rglob("*.gz"))
print(f"folder: {total:,} bytes raw, {gz:,} bytes gzip ({len(list(stage.rglob('*.gz')))} files)")
PY
for entry in "$stage"/*; do
    if [[ -d $entry ]]; then rm -rf "${out:?}/$(basename "$entry")"; fi
    mv -f "$entry" "$out/"
done
rmdir "$stage"
# Old hashed wasm files from earlier builds.
newest=$(ls -t "$out"/app_bg.*.wasm | head -1)
for old in "$out"/app_bg.*.wasm "$out"/app_bg.*.wasm.gz; do
    [[ $old == "$newest" || $old == "$newest.gz" ]] || rm -f "$old"
done
echo "Built $profile in $((SECONDS - start)) s. Static folder: $out"
