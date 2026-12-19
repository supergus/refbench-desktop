#!/usr/bin/env bash
# Build RefBench.app around the compiled refbench CLI.
# Run on macOS. Optional Developer ID signing uses hardened runtime + timestamp.

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"

ARCH="host"
SIGN_IDENTITY=""
CLI_BIN=""
OUT_DIR="$ROOT/dist/macos"
MAKE_ZIP=0

usage() {
    cat <<'EOF'
Usage: packaging/macos/build_app_bundle.sh [options]

  --arch arm64|x86_64|universal   Launcher architecture (default: host)
  --cli PATH                      Compiled refbench binary (default: target/release/refbench)
  --out DIR                       Directory that will contain RefBench.app (default: dist/macos)
  --sign "Developer ID Application: ..." 
                                  Sign refbench, RefBenchLauncher, then RefBench.app
  --zip                           Also write RefBench.app.zip with ditto for notarytool
  -h, --help                      Show this help
EOF
}

while [[ $# -gt 0 ]]; do
    case "$1" in
        --arch)
            ARCH="${2:-}"
            shift 2
            ;;
        --cli)
            CLI_BIN="${2:-}"
            shift 2
            ;;
        --out)
            OUT_DIR="${2:-}"
            shift 2
            ;;
        --sign)
            SIGN_IDENTITY="${2:-}"
            shift 2
            ;;
        --zip)
            MAKE_ZIP=1
            shift
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        *)
            echo "unknown argument: $1" >&2
            usage >&2
            exit 2
            ;;
    esac
done

if [[ "$(uname -s)" != "Darwin" ]]; then
    echo "build_app_bundle.sh must run on macOS" >&2
    exit 1
fi

case "$ARCH" in
    host|arm64|x86_64|universal) ;;
    *)
        echo "--arch must be arm64, x86_64, or universal" >&2
        exit 2
        ;;
esac

if [[ -z "$CLI_BIN" ]]; then
    CLI_BIN="$ROOT/target/release/refbench"
fi
if [[ ! -f "$CLI_BIN" ]]; then
    echo "missing refbench binary: $CLI_BIN" >&2
    echo "build it first: cargo build --release -p refbench-cli" >&2
    exit 1
fi

if ! command -v swiftc >/dev/null 2>&1; then
    echo "swiftc not found; install Xcode or the Command Line Tools" >&2
    exit 1
fi

HOST_ARCH="$(uname -m)"
if [[ "$ARCH" == "host" ]]; then
    ARCH="$HOST_ARCH"
fi

WORKDIR="$(mktemp -d "${TMPDIR:-/tmp}/refbench-app.XXXXXX")"
cleanup() {
    rm -rf "$WORKDIR"
}
trap cleanup EXIT

compile_launcher() {
    local target_arch="$1"
    local output="$2"
    swiftc -O \
        -target "${target_arch}-apple-macos12.0" \
        -framework AppKit \
        -framework Foundation \
        -o "$output" \
        "$SCRIPT_DIR/RefBenchLauncher.swift"
}

LAUNCHER="$WORKDIR/RefBenchLauncher"
if [[ "$ARCH" == "universal" ]]; then
    compile_launcher arm64 "$WORKDIR/RefBenchLauncher.arm64"
    compile_launcher x86_64 "$WORKDIR/RefBenchLauncher.x86_64"
    lipo -create -output "$LAUNCHER" \
        "$WORKDIR/RefBenchLauncher.arm64" \
        "$WORKDIR/RefBenchLauncher.x86_64"
else
    compile_launcher "$ARCH" "$LAUNCHER"
fi

APP="$OUT_DIR/RefBench.app"
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS"
cp "$SCRIPT_DIR/Info.plist" "$APP/Contents/Info.plist"
cp "$CLI_BIN" "$APP/Contents/MacOS/refbench"
cp "$LAUNCHER" "$APP/Contents/MacOS/RefBenchLauncher"
chmod +x "$APP/Contents/MacOS/refbench" "$APP/Contents/MacOS/RefBenchLauncher"
printf 'APPL????' > "$APP/Contents/PkgInfo"

if [[ -n "$SIGN_IDENTITY" ]]; then
    codesign --force --options runtime --timestamp --sign "$SIGN_IDENTITY" \
        "$APP/Contents/MacOS/refbench"
    codesign --force --options runtime --timestamp --sign "$SIGN_IDENTITY" \
        "$APP/Contents/MacOS/RefBenchLauncher"
    codesign --force --options runtime --timestamp --sign "$SIGN_IDENTITY" \
        "$APP"
fi

echo "built $APP"

if [[ "$MAKE_ZIP" -eq 1 ]]; then
    ZIP_PATH="$OUT_DIR/RefBench.app.zip"
    rm -f "$ZIP_PATH"
    ditto -c -k --keepParent "$APP" "$ZIP_PATH"
    echo "built $ZIP_PATH"
fi
