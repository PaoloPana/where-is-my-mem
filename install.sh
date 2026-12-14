#!/bin/sh
# Install or update where-is-my-mem from its GitHub releases.
#
#   curl -fsSL https://raw.githubusercontent.com/PaoloPana/where-is-my-mem/main/install.sh | sh
#
# Options (pass them after `sh -s --` when piping):
#   --version <tag>   install this release instead of the latest (env: WIMM_VERSION)
#   --dir <dir>       install directory, default ~/.local/bin (env: WIMM_INSTALL_DIR);
#                     sudo is used only if you pick a directory you cannot write to
#   --force           reinstall even if this version is already installed
#   --uninstall       remove the binary from the install directory
#   -h, --help        show this help
#
# Downloads come from the public release pages on github.com (no API, no token).
# WIMM_DOWNLOAD_BASE replaces https://github.com/PaoloPana/where-is-my-mem/releases,
# e.g. for a mirror laid out the same way (<base>/latest, <base>/download/<tag>/<file>).
#
# The whole script is a function called on the last line, so a truncated download
# runs nothing. It only writes the binary in the install directory and a temporary
# directory that is removed on exit.

set -eu

wimm_install() {
    BIN=where-is-my-mem
    REPO=PaoloPana/where-is-my-mem
    BASE=${WIMM_DOWNLOAD_BASE:-https://github.com/$REPO/releases}
    BASE=${BASE%/}
    # Only HTTPS, unless a mirror on plain HTTP was asked for explicitly.
    case $BASE in
        http://*) PROTO='=http,https' ;;
        *) PROTO='=https' ;;
    esac

    version=${WIMM_VERSION:-}
    dir=${WIMM_INSTALL_DIR:-}
    force=0
    uninstall=0
    while [ $# -gt 0 ]; do
        case $1 in
            --version) [ $# -ge 2 ] || die "--version needs a value"; version=$2; shift ;;
            --version=*) version=${1#*=} ;;
            --dir) [ $# -ge 2 ] || die "--dir needs a value"; dir=$2; shift ;;
            --dir=*) dir=${1#*=} ;;
            --force) force=1 ;;
            --uninstall) uninstall=1 ;;
            -h | --help) usage; return 0 ;;
            *) die "unknown option: $1 (see --help)" ;;
        esac
        shift
    done

    # sudo only for a directory the user chose explicitly and cannot write to.
    explicit_dir=1
    if [ -z "$dir" ]; then
        [ -n "${HOME:-}" ] || die "HOME is not set; choose a directory with --dir"
        dir=$HOME/.local/bin
        explicit_dir=0
    fi
    case $dir in
        /*) ;;
        *) dir=$(pwd)/$dir ;;
    esac
    dest=$dir/$BIN

    if [ "$uninstall" = 1 ]; then
        if [ ! -e "$dest" ]; then
            say "$BIN is not installed in $dir; nothing to do"
            return 0
        fi
        prepare_dir
        $SUDO rm -f "$dest"
        say "removed $dest"
        return 0
    fi

    detect_target
    detect_tools

    tmp=$(mktemp -d 2>/dev/null || mktemp -d -t wimm)
    # Cleanup on exit and on interruption (the EXIT trap also runs after a signal exit).
    trap 'rm -rf "$tmp"' EXIT
    trap 'exit 130' INT
    trap 'exit 143' TERM HUP
    trap 'exit 141' PIPE

    if [ -n "$version" ]; then
        tag=$version
    else
        latest_tag
    fi
    new_version=${tag#v}

    installed=$(installed_version)
    if [ -n "$installed" ] && [ "$force" = 0 ]; then
        if [ "$installed" = "$new_version" ]; then
            say "$BIN $installed is already installed in $dir and up to date"
            check_path
            return 0
        fi
        if [ -z "$version" ] && version_gt "$installed" "$new_version"; then
            say "$BIN $installed in $dir is newer than the latest release ($new_version); leaving it"
            say "use --version $tag or --force to install $new_version anyway"
            return 0
        fi
    fi

    # The small checksum file first: it also tells whether the release exists.
    fetch_checksum

    if [ "$installed" = "$new_version" ]; then
        say "reinstalling $BIN $new_version ($target)"
    elif [ -n "$installed" ]; then
        say "updating $BIN $installed -> $new_version ($target)"
    else
        say "installing $BIN $new_version ($target)"
    fi
    download "$BASE/download/$tag/$archive" "$tmp/$archive" ||
        die "download of $archive failed ($(describe_status))"

    expected=$(awk 'NR == 1 { print tolower($1) }' "$tmp/$archive.sha256")
    actual=$(sha256_of "$tmp/$archive")
    if [ -z "$expected" ] || [ "$expected" != "$actual" ]; then
        die "checksum mismatch for $archive
  expected: $expected
  actual:   $actual
nothing was installed"
    fi
    say "checksum verified (sha256 $actual)"

    mkdir "$tmp/x"
    tar -xzf "$tmp/$archive" -C "$tmp/x"
    src=$tmp/x/$BIN-$tag-$target/$BIN
    [ -f "$src" ] || die "$archive does not contain $BIN-$tag-$target/$BIN"
    chmod 755 "$src"

    prepare_dir
    # Copy next to the destination, then rename: an update never leaves a half-written
    # binary, and works while the old one is running.
    part=$dir/.$BIN.part.$$
    $SUDO cp "$src" "$part"
    $SUDO chmod 755 "$part"
    if ! $SUDO mv -f "$part" "$dest"; then
        $SUDO rm -f "$part"
        die "could not write $dest"
    fi

    if out=$("$dest" --version 2>/dev/null); then
        say "installed $out to $dest"
    else
        say "installed $BIN $new_version to $dest"
        warn "$dest --version failed; the binary may not run on this system"
    fi
    check_path
}

usage() {
    cat <<'EOF'
Install or update where-is-my-mem from its GitHub releases.

Options:
  --version <tag>   install this release instead of the latest (env: WIMM_VERSION)
  --dir <dir>       install directory, default ~/.local/bin (env: WIMM_INSTALL_DIR)
  --force           reinstall even if this version is already installed
  --uninstall       remove the binary from the install directory
  -h, --help        show this help
EOF
}

say() { printf 'where-is-my-mem: %s\n' "$*"; }
warn() { printf 'where-is-my-mem: warning: %s\n' "$*" >&2; }
die() {
    printf 'where-is-my-mem: error: %s\n' "$*" >&2
    exit 1
}

detect_target() {
    os=$(uname -s)
    arch=$(uname -m)
    case $os in
        Linux)
            case $arch in
                x86_64 | amd64) target=x86_64-unknown-linux-musl ;;
                aarch64 | arm64) target=aarch64-unknown-linux-musl ;;
                armv7* | armv8l) target=armv7-unknown-linux-musleabihf ;;
                *) die "no prebuilt binary for Linux $arch; build from source (see the README)" ;;
            esac
            ;;
        Darwin)
            # Under Rosetta, uname -m says x86_64 on Apple silicon: prefer the native build.
            if [ "$arch" = x86_64 ] && [ "$(sysctl -n hw.optional.arm64 2>/dev/null)" = 1 ]; then
                arch=arm64
            fi
            case $arch in
                x86_64) target=x86_64-apple-darwin ;;
                arm64 | aarch64) target=aarch64-apple-darwin ;;
                *) die "no prebuilt binary for macOS $arch; build from source (see the README)" ;;
            esac
            ;;
        MINGW* | MSYS* | CYGWIN* | Windows_NT)
            die "this script installs on Linux and macOS. On Windows, download
where-is-my-mem-<version>-x86_64-pc-windows-msvc.zip from
  https://github.com/$REPO/releases
and put where-is-my-mem.exe in a folder on your PATH."
            ;;
        *) die "no prebuilt binary for $os $arch; build from source (see the README)" ;;
    esac
}

detect_tools() {
    if command -v curl >/dev/null 2>&1; then
        downloader=curl
    elif command -v wget >/dev/null 2>&1; then
        downloader=wget
    else
        die "curl or wget is required"
    fi
    command -v tar >/dev/null 2>&1 || die "tar is required"
    if command -v sha256sum >/dev/null 2>&1; then
        hasher=sha256sum
    elif command -v shasum >/dev/null 2>&1; then
        hasher=shasum
    elif command -v openssl >/dev/null 2>&1; then
        hasher=openssl
    else
        die "sha256sum, shasum or openssl is required to verify the download"
    fi
}

sha256_of() {
    case $hasher in
        sha256sum) sha256sum "$1" | awk '{ print tolower($1) }' ;;
        shasum) shasum -a 256 "$1" | awk '{ print tolower($1) }' ;;
        openssl) openssl dgst -sha256 -r "$1" | awk '{ print tolower($1) }' ;;
    esac
}

# download URL OUT: follows redirects; sets $status to the HTTP status (000 when the
# server could not be reached) and fails unless it is 2xx.
download() {
    status=000
    if [ "$downloader" = curl ]; then
        status=$(curl -sSL --proto "$PROTO" --proto-redir "$PROTO" -o "$2" -w '%{http_code}' "$1") ||
            true
    else
        wget -q -S -O "$2" "$1" 2>"$tmp/headers" || true
        status=$(wget_status)
    fi
    case $status in
        2??) return 0 ;;
        *) return 1 ;;
    esac
}

# redirect_of URL: the Location the URL redirects to, without following it.
redirect_of() {
    status=000
    if [ "$downloader" = curl ]; then
        out=$(curl -sS --proto "$PROTO" -o /dev/null -w '%{http_code} %{redirect_url}' "$1") || true
        status=${out%% *}
        location=${out#* }
        [ "$location" != "$out" ] || location=
    else
        wget -q -S --max-redirect=0 -O /dev/null "$1" 2>"$tmp/headers" || true
        status=$(wget_status)
        location=$(awk 'tolower($1) == "location:" { l = $2 } END { print l }' "$tmp/headers" |
            tr -d '\r')
    fi
}

wget_status() {
    awk '$1 ~ /^HTTP\// { s = $2 } END { print s ? s : "000" }' "$tmp/headers"
}

describe_status() {
    case $status in
        000) echo "could not connect; check your network connection" ;;
        *) echo "HTTP $status" ;;
    esac
}

# latest_tag: sets $tag from where <base>/latest redirects (.../releases/tag/<tag>).
latest_tag() {
    redirect_of "$BASE/latest"
    case $location in
        */releases/tag/?*) tag=${location##*/releases/tag/} ;;
        *)
            case $status in
                30?) die "$REPO has no published release yet" ;;
                404) die "could not find the latest release at $BASE/latest (HTTP 404: the repository does not exist or is not public)" ;;
                *) die "could not find the latest release at $BASE/latest ($(describe_status))" ;;
            esac
            ;;
    esac
}

# fetch_checksum: downloads $archive.sha256 for $tag, trying v<tag> / <tag> without
# the v when an explicit version is not found; sets $archive.
fetch_checksum() {
    archive=$BIN-$tag-$target.tar.gz
    download "$BASE/download/$tag/$archive.sha256" "$tmp/$archive.sha256" && return 0
    if [ "$status" = 404 ] && [ -n "$version" ]; then
        case $tag in
            v*) alt=${tag#v} ;;
            *) alt=v$tag ;;
        esac
        alt_archive=$BIN-$alt-$target.tar.gz
        if download "$BASE/download/$alt/$alt_archive.sha256" "$tmp/$alt_archive.sha256"; then
            tag=$alt
            archive=$alt_archive
            return 0
        fi
        status=404
    fi
    case $status in
        404) die "release $tag not found, or it has no $archive (see https://github.com/$REPO/releases)" ;;
        *) die "download of $archive.sha256 failed ($(describe_status))" ;;
    esac
}

installed_version() {
    [ -x "$dest" ] || return 0
    "$dest" --version 2>/dev/null | awk 'NR == 1 { print $NF }' || true
}

# version_gt A B: A > B, comparing dot-separated numbers (0.10.0 > 0.9.1).
version_gt() {
    awk -v a="$1" -v b="$2" 'BEGIN {
        na = split(a, x, "."); nb = split(b, y, ".")
        n = na > nb ? na : nb
        for (i = 1; i <= n; i++) {
            if (x[i] + 0 > y[i] + 0) exit 0
            if (x[i] + 0 < y[i] + 0) exit 1
        }
        exit 1
    }'
}

# Make sure $dir exists and is writable; sets $SUDO.
prepare_dir() {
    SUDO=
    if [ -d "$dir" ] && [ -w "$dir" ]; then return 0; fi
    if [ ! -e "$dir" ] && mkdir -p "$dir" 2>/dev/null; then return 0; fi
    if [ "$explicit_dir" = 0 ]; then
        die "cannot write to $dir; choose another directory with --dir"
    fi
    command -v sudo >/dev/null 2>&1 || die "cannot write to $dir, and sudo is not available"
    say "$dir is not writable by you; using sudo"
    SUDO=sudo
    $SUDO mkdir -p "$dir"
}

check_path() {
    case :${PATH:-}: in
        *:"$dir":* | *:"$dir"/:*)
            found=$(command -v "$BIN" 2>/dev/null || true)
            if [ -n "$found" ] && [ "$found" != "$dest" ]; then
                warn "$found comes before $dest on your PATH, so '$BIN' runs that one"
            fi
            ;;
        *)
            warn "$dir is not on your PATH. Add it, e.g. in ~/.profile or your shell's rc file:"
            # shellcheck disable=SC2016 # $PATH is meant literally here
            printf '    export PATH="%s:$PATH"\n' "$dir" >&2
            ;;
    esac
}

SUDO=
tmp=
wimm_install "$@"
