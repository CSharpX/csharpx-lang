#!/bin/sh
# Install one pinned CSharpX release for this user. Run with sh, without sudo.
set -eu

fail() {
    printf 'CSharpX: %s\n' "$*" >&2
    exit 1
}

fetch() {
    if [ -n "$assets" ]; then
        cp "$assets/$1" "$stage/$1"
    else
        curl -q --fail --silent --show-error --location --proto '=https' \
            --retry 2 --output "$stage/$1" "$release/$1"
    fi
}

configure_path() {
    [ "$modify" = yes ] || return 0
    case "${SHELL##*/}" in
        zsh) profile="$HOME/.zshrc" ;;
        bash)
            profile="$HOME/.bashrc"
            if [ "$os" = Darwin ]; then
                profile="$HOME/.bash_profile"
                for login in .bash_profile .bash_login .profile; do
                    if [ -f "$HOME/$login" ]; then profile="$HOME/$login"; break; fi
                done
            fi
            ;;
        *) printf '%s\n' 'Add the SDK bin directory to your shell PATH manually.'; return ;;
    esac
    line='case ":$PATH:" in *":$HOME/.csharpx/bin:"*) ;; *) export PATH="$HOME/.csharpx/bin:$PATH" ;; esac'
    if [ -L "$profile" ] || { [ -e "$profile" ] && [ ! -f "$profile" ]; }; then
        printf 'Skipping non-regular profile %s.\n' "$profile"
    elif ! grep -qFx "$line" "$profile" 2>/dev/null; then
        printf '\n# CSharpX SDK\n%s\n' "$line" >> "$profile"
        printf 'Updated %s for new terminals.\n' "$profile"
    fi
}

main() {
    version=0.34.0-alpha.1
    release="https://github.com/CSharpX/csharpx-lang/releases/download/v$version"
    assets=
    modify=yes
    tools=no
    while [ "$#" -gt 0 ]; do
        case "$1" in
            --asset-dir) assets=${2:?Missing asset directory}; shift ;;
            --no-modify-path) modify=no ;;
            --with-tools) tools=yes ;;
            --help) echo 'Usage: sh install.sh [--asset-dir DIR] [--no-modify-path] [--with-tools]'; exit 0 ;;
            *) fail "Unknown option $1. Run with --help for usage." ;;
        esac
        shift
    done
    os=$(uname -s)
    case "$os-$(uname -m)" in
        Darwin-arm64) host=aarch64-apple-darwin ;;
        Darwin-x86_64) host=x86_64-apple-darwin ;;
        Linux-x86_64) host=x86_64-unknown-linux-gnu ;;
        *) fail 'Supported systems are macOS (Apple Silicon or Intel) and Linux x86_64 (glibc).' ;;
    esac
    if [ "$tools" = yes ]; then
        if [ "$os" != Linux ] || ! grep -Eq '^ID=(ubuntu|"ubuntu")$' /etc/os-release ||
                ! grep -Eq '^VERSION_ID=(24\.04|"24\.04")$' /etc/os-release; then
            fail '--with-tools requires Ubuntu 24.04 x86_64.'
        fi
    fi
    case "${HOME:-}" in /*) ;; *) fail 'An absolute HOME is required.' ;; esac
    root="$HOME/.csharpx"
    sdk="$root/$version"
    link="$root/bin/csxx"
    archive="csharpx-sdk-$version-$host.zip"
    umask 077
    mkdir -p "$root"
    stage=$(mktemp -d "$root/.install.XXXXXXXX")
    trap 'rm -rf "$stage"' EXIT
    trap 'exit 1' HUP INT TERM
    printf 'Checking CSharpX %s (%s)...\n' "$version" "$host"
    fetch SHA256SUMS
    expected=$(awk -v name="$archive" '
        $2 == name && NF == 2 { count++; print tolower($1) }
        END { if (count != 1) exit 1 }
    ' "$stage/SHA256SUMS") || fail "Expected exactly one checksum for $archive."
    fetch "$archive"
    if [ "$os" = Darwin ]; then
        result=$(shasum -a 256 < "$stage/$archive")
    else
        result=$(sha256sum < "$stage/$archive")
    fi
    [ "${result%% *}" = "$expected" ] || fail "SHA-256 mismatch for $archive."

    if [ "$tools" = yes ]; then
        printf '%s\n' 'Installing native build tools, HTTP and SQLite headers using sudo apt-get.'
        sudo apt-get install clang build-essential unzip libcurl4-openssl-dev libsqlite3-dev
    fi
    unpacked="$stage/${archive%.zip}"
    unzip -q "$stage/$archive" -d "$stage"
    binary="$unpacked/bin/csxx"
    chmod +x "$binary"
    [ "$("$binary" --version)" = "csxx $version" ] || fail "Cannot run csxx $version on this host."
    if ! "$binary" doctor; then
        if [ "$os" = Darwin ]; then
            fail 'Install Xcode Command Line Tools (xcode-select --install) and retry.'
        fi
        fail 'Install Clang 15+ and C development tools (Ubuntu 24.04: sudo apt install clang build-essential) and retry.'
    fi

    # Keep user edits to the examples and refuse to overwrite unrelated files.
    [ ! -L "$root/bin" ] || fail "Refusing to install through the symlink $root/bin."
    if [ -L "$link" ]; then
        case "$(readlink "$link")" in
            ../[0-9]*/bin/csxx) ;;
            *) fail "Unrelated symlink at $link." ;;
        esac
    elif [ -e "$link" ]; then
        fail "File already exists at $link."
    fi
    if [ -e "$sdk" ] || [ -L "$sdk" ]; then
        [ ! -L "$sdk" ] && [ -f "$sdk/bin/csxx" ] && [ -x "$sdk/bin/csxx" ] &&
            cmp -s "$binary" "$sdk/bin/csxx" || fail "Another SDK already exists at $sdk."
    else
        mv "$unpacked" "$sdk"
    fi
    mkdir -p "$root/bin"
    ln -sfn "../$version/bin/csxx" "$link"
    printf 'Installed %s\n' "$link"
    SHELL=${SHELL:-}
    configure_path
    printf '%s\n' 'In this terminal, run:' '  export PATH="$HOME/.csharpx/bin:$PATH"' \
        '  csxx new HelloWorld' '  csxx run HelloWorld'
}

main "$@"
