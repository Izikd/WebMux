#!/usr/bin/env bash
# Build, test and install WebMux (Tauri). Needs Command Line Tools, Rust (~/.cargo) and Node (npx).
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
export PATH="$HOME/.cargo/bin:$PATH"
BUNDLE="$SCRIPT_DIR/target/release/bundle/macos/WebMux.app"
INSTALL="/Applications/WebMux.app"
TEST_HOME="${TEST_HOME:-/tmp/webmux-test-home}"

info() { printf "\033[1;34m==>\033[0m %s\n" "$1"; }
ok()   { printf "\033[1;32m==>\033[0m %s\n" "$1"; }
fail() { printf "\033[1;31m==>\033[0m %s\n" "$1" >&2; exit 1; }

# Version from git, like the Swift build: "v0.4.0-2-g043b9b7" -> bundle version
# "0.4.0-2-g043b9b7" (Tauri needs semver), About shows the full describe string.
bundle_version() {
    local v="${WEBMUX_VERSION#v}"
    [[ "$v" =~ ^[0-9]+\.[0-9]+\.[0-9]+ ]] && { echo "$v"; return; }
    echo "0.0.0-${v:-dev}"
}

bundle() {
    export WEBMUX_VERSION="${WEBMUX_VERSION:-$(git -C "$SCRIPT_DIR" describe --tags --match "v*" --always --dirty 2>/dev/null || echo dev)}"
    export WEBMUX_BUILD_DATE="$(date '+%Y-%m-%d')"
    local version; version="$(bundle_version)"
    info "Building release bundle $WEBMUX_VERSION..."
    (cd "$SCRIPT_DIR" && npx --yes @tauri-apps/cli@2 build --config "{\"version\": \"$version\"}" ${TAURI_BUILD_ARGS:-})
    ok "Built $BUNDLE"
}

# Quits the installed copy only (an isolated test run has the same bundle id).
quit_webmux() {
    osascript -e "tell application \"$INSTALL\" to quit" >/dev/null 2>&1 || true
    for _ in $(seq 1 20); do
        pgrep -f "^$INSTALL/Contents/MacOS/WebMux" >/dev/null || return 0
        sleep 0.5
    done
    fail "WebMux didn't quit; quit it and try again."
}

# One-time copy of everything WebMux stores, taken before the first switch.
# APFS clones (cp -c): instant and takes no extra space until files change.
backup_once() {
    local dest="$HOME/Library/Application Support/WebMux-backup-before-tauri"
    [[ -d "$dest" ]] && { info "Backup already exists: $dest"; return; }
    info "Backing up website data, services and settings to $dest ..."
    mkdir -p "$dest"
    cp -cR "$HOME/Library/WebKit/com.webmux.app" "$dest/WebKit" 2>/dev/null || true
    cp -cR "$HOME/Library/Application Support/WebMux" "$dest/ApplicationSupport" 2>/dev/null || true
    defaults export com.webmux.app "$dest/com.webmux.app.plist" 2>/dev/null || true
    ok "Backup done"
}

# Runs the bundle against a clone of your real data in a throwaway home, so
# nothing it does can touch the real data. Logins carry over to the clone.
test_isolated() {
    [[ -d "$BUNDLE" ]] || bundle
    info "Preparing isolated home at $TEST_HOME ..."
    rm -rf "$TEST_HOME"
    mkdir -p "$TEST_HOME/Library/WebKit" "$TEST_HOME/Library/Application Support" "$TEST_HOME/Library/Preferences"
    cp -cR "$HOME/Library/WebKit/com.webmux.app" "$TEST_HOME/Library/WebKit/" 2>/dev/null || true
    cp -cR "$HOME/Library/Application Support/WebMux" "$TEST_HOME/Library/Application Support/" 2>/dev/null || true
    defaults export com.webmux.app - > "$TEST_HOME/Library/Preferences/com.webmux.app.plist" 2>/dev/null || true
    info "Launching (Ctrl+C to stop)..."
    CFFIXED_USER_HOME="$TEST_HOME" "$BUNDLE/Contents/MacOS/WebMux"
}

install() {
    bundle
    quit_webmux
    backup_once
    info "Installing to $INSTALL ..."
    rm -rf "$INSTALL"
    cp -R "$BUNDLE" "$INSTALL"
    ok "Installed $INSTALL"
    open "$INSTALL"
}

case "${1:-bundle}" in
    run)     (cd "$SCRIPT_DIR" && cargo run) ;;
    bundle)  bundle ;;
    test)    (cd "$SCRIPT_DIR" && cargo test) ;;
    isolated) test_isolated ;;
    install) install ;;
    *) fail "Usage: $(basename "$0") [run|bundle|test|isolated|install]" ;;
esac
