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
# While the repository is private, set GITHUB_TOKEN or GH_TOKEN to a token that can
# read it, or be logged in with the GitHub CLI (`gh auth login`).
#
# The whole script is a function called on the last line, so a truncated download
# runs nothing. It only writes the binary in the install directory and a temporary
# directory that is removed on exit.

set -eu

wimm_install() {
    BIN=where-is-my-mem
    REPO=${WIMM_REPO:-PaoloPana/where-is-my-mem}
    API=https://api.github.com/repos/$REPO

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
    find_token

    tmp=$(mktemp -d 2>/dev/null || mktemp -d -t wimm)
    # Cleanup on exit and on interruption (the EXIT trap also runs after a signal exit).
    trap 'rm -rf "$tmp"' EXIT
    trap 'exit 130' INT
    trap 'exit 143' TERM HUP

    fetch_release "$version"
    tag=$(json_field tag_name <"$tmp/release.json")
    [ -n "$tag" ] || die "could not read the release tag from the GitHub API response"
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

    archive=$BIN-$tag-$target.tar.gz
    archive_url=$(asset_url "$archive")
    [ -n "$archive_url" ] || die "release $tag has no $archive"
    sum_url=$(asset_url "$archive.sha256")
    [ -n "$sum_url" ] || die "release $tag has no $archive.sha256"

    if [ "$installed" = "$new_version" ]; then
        say "reinstalling $BIN $new_version ($target)"
    elif [ -n "$installed" ]; then
        say "updating $BIN $installed -> $new_version ($target)"
    else
        say "installing $BIN $new_version ($target)"
    fi
    download "$archive_url" "$tmp/$archive" application/octet-stream ||
        download_failed "$archive"
    download "$sum_url" "$tmp/$archive.sha256" application/octet-stream ||
        download_failed "$archive.sha256"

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

While the repository is private, set GITHUB_TOKEN or GH_TOKEN, or log in with `gh`.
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

find_token() {
    token=${GITHUB_TOKEN:-${GH_TOKEN:-}}
    token_from=GITHUB_TOKEN/GH_TOKEN
    if [ -z "$token" ] && command -v gh >/dev/null 2>&1; then
        token=$(gh auth token 2>/dev/null || true)
        token_from="gh auth token"
    fi
}

sha256_of() {
    case $hasher in
        sha256sum) sha256sum "$1" | awk '{ print tolower($1) }' ;;
        shasum) shasum -a 256 "$1" | awk '{ print tolower($1) }' ;;
        openssl) openssl dgst -sha256 -r "$1" | awk '{ print tolower($1) }' ;;
    esac
}

# download URL OUT ACCEPT: sets $status to the HTTP status; fails unless it is 2xx.
# The token goes only to api.github.com: curl drops it when a redirect leaves the
# host, and wget, which would resend it, stops at the redirect and follows it
# in a second request without the token.
download() {
    status=000
    auth=
    case $1 in
        https://api.github.com/*) [ -z "$token" ] || auth="Authorization: Bearer $token" ;;
    esac
    if [ "$downloader" = curl ]; then
        if [ -n "$auth" ]; then
            status=$(curl -sSL --proto '=https' --tlsv1.2 -o "$2" -w '%{http_code}' \
                -H "Accept: $3" -H "$auth" "$1") || true
        else
            status=$(curl -sSL --proto '=https' --tlsv1.2 -o "$2" -w '%{http_code}' \
                -H "Accept: $3" "$1") || true
        fi
    else
        if [ -n "$auth" ]; then
            wget -q -S --max-redirect=0 -O "$2" --header="Accept: $3" --header="$auth" "$1" \
                2>"$tmp/headers" || true
            status=$(wget_status)
            case $status in
                30[1278])
                    location=$(awk 'tolower($1) == "location:" { l = $2 } END { print l }' "$tmp/headers" | tr -d '\r')
                    [ -n "$location" ] || return 1
                    wget -q -S -O "$2" --header="Accept: $3" "$location" 2>"$tmp/headers" || true
                    status=$(wget_status)
                    ;;
            esac
        else
            wget -q -S -O "$2" --header="Accept: $3" "$1" 2>"$tmp/headers" || true
            status=$(wget_status)
        fi
    fi
    case $status in
        2??) return 0 ;;
        *) return 1 ;;
    esac
}

download_failed() {
    if [ "$status" = 404 ] && [ -z "$token" ]; then
        die "download of $1 failed (HTTP 404).
$(private_hint)"
    fi
    die "download of $1 failed (HTTP $status)"
}

private_hint() {
    printf '%s\n' "The repository may be private: anonymous downloads only work once it is public.
Set GITHUB_TOKEN (or GH_TOKEN) to a token that can read $REPO, or log in with
\`gh auth login\`, and run the installer again."
}

wget_status() {
    awk '$1 ~ /^HTTP\// { s = $2 } END { print s ? s : "000" }' "$tmp/headers"
}

# fetch_release [TAG]: the release metadata, into $tmp/release.json.
fetch_release() {
    if [ -z "$1" ]; then
        what="the latest release"
        download "$API/releases/latest" "$tmp/release.json" application/vnd.github+json && return 0
    else
        what="release $1"
        download "$API/releases/tags/$1" "$tmp/release.json" application/vnd.github+json && return 0
        # Accept 0.1.0 for a tag v0.1.0 and the other way round.
        case $1 in
            v*) alt=${1#v} ;;
            *) alt=v$1 ;;
        esac
        if [ "$status" = 404 ]; then
            download "$API/releases/tags/$alt" "$tmp/release.json" application/vnd.github+json &&
                return 0
            status=404
        fi
    fi
    case $status in
        404)
            if [ -z "$token" ]; then
                die "$what of $REPO was not found (HTTP 404).
$(private_hint)"
            fi
            die "$what of $REPO was not found (HTTP 404) with the token from $token_from.
Check the version, and that the token can read $REPO (fine-grained tokens need
Contents: read on it)."
            ;;
        401) die "GitHub rejected the token from $token_from (HTTP 401); it may have expired" ;;
        403 | 429) die "GitHub refused the request (HTTP $status), possibly the API rate limit; set GITHUB_TOKEN to raise it" ;;
        000) die "could not reach api.github.com; check your network connection" ;;
        *) die "could not get $what of $REPO (HTTP $status)" ;;
    esac
}

# Flatten the JSON to one "key":value per line. Release names, tags and asset names
# have no commas or braces, which is all this needs.
json_lines() {
    # shellcheck disable=SC2020 # each of the five characters becomes a newline
    tr ',{}[]' '\n\n\n\n\n' | sed 's/^[[:space:]]*//; s/"[[:space:]]*:[[:space:]]*/":/'
}

json_field() {
    json_lines | sed -n "s/^\"$1\":\"\\([^\"]*\\)\".*/\\1/p" | head -n 1
}

# asset_url NAME: where to download that asset of the release, empty if absent.
# With a token, the API URL (the only one that works for a private repository);
# without, the public download URL.
asset_url() {
    json_lines <"$tmp/release.json" | awk -v name="$1" -v api="${token:+1}" '
        /^"url":"https:\/\/api\.github\.com\/repos\/.*\/releases\/assets\/[0-9]+"/ {
            u = substr($0, 8); sub(/"$/, "", u); next
        }
        /^"browser_download_url":/ {
            b = substr($0, 25); sub(/"$/, "", b)
            if (n == name) { print (api ? u : b); exit }
            next
        }
        /^"name":/ { n = substr($0, 9); sub(/"$/, "", n) }
    '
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
token=
tmp=
wimm_install "$@"
