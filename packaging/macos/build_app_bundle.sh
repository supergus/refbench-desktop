#!/usr/bin/env bash
# Build RefBench.app.
# Default: bundle the native refbench-app GUI (no Terminal/.command wrapper).
# Optional --cli PATH wraps the compiled refbench CLI with RefBenchLauncher.
# Run on macOS. Optional Developer ID signing uses hardened runtime + timestamp.

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"

ARCH="host"
SIGN_IDENTITY=""
CLI_BIN=""
GUI_BIN=""
OUT_DIR="$ROOT/dist/macos"
MAKE_ZIP=0
MODE="gui"

usage() {
    cat <<'EOF'
Usage: packaging/macos/build_app_bundle.sh [options]

  --gui PATH                      Compiled refbench-app binary (default: target/release/refbench-app)
  --cli PATH                      Bundle the CLI plus Terminal launcher instead of the GUI
  --arch arm64|x86_64|universal   Launcher architecture when using --cli (default: host)
  --out DIR                       Directory that will contain RefBench.app (default: dist/macos)
  --sign "Developer ID Application: ..."
                                  Sign the bundled binary, launcher if present, then RefBench.app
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
            MODE="cli"
            CLI_BIN="${2:-}"
            shift 2
            ;;
        --gui)
            MODE="gui"
            GUI_BIN="${2:-}"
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

APP="$OUT_DIR/RefBench.app"
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS"
cp "$SCRIPT_DIR/Info.plist" "$APP/Contents/Info.plist"
printf 'APPL????' > "$APP/Contents/PkgInfo"

if [[ "$MODE" == "gui" ]]; then
    if [[ -z "$GUI_BIN" ]]; then
        GUI_BIN="$ROOT/target/release/refbench-app"
    fi
    if [[ ! -f "$GUI_BIN" ]]; then
        echo "missing refbench-app binary: $GUI_BIN" >&2
        echo "build it first: cargo build --release -p refbench-app" >&2
        exit 1
    fi
    # Native GUI is the bundle executable. No Terminal/.command wrapper.
    /usr/libexec/PlistBuddy -c "Set :CFBundleExecutable RefBench" "$APP/Contents/Info.plist" 2>/dev/null \
        || python3 - "$APP/Contents/Info.plist" <<'PY'
import pathlib, sys
path = pathlib.Path(sys.argv[1])
text = path.read_text(encoding="utf-8")
path.write_text(text.replace("<string>RefBenchLauncher</string>", "<string>RefBench</string>", 1), encoding="utf-8")
PY
    cp "$GUI_BIN" "$APP/Contents/MacOS/RefBench"
    chmod +x "$APP/Contents/MacOS/RefBench"
    if [[ -n "$SIGN_IDENTITY" ]]; then
        codesign --force --options runtime --timestamp --sign "$SIGN_IDENTITY" \
            "$APP/Contents/MacOS/RefBench"
        codesign --force --options runtime --timestamp --sign "$SIGN_IDENTITY" \
            "$APP"
    fi
    echo "built $APP"
else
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

    cp "$CLI_BIN" "$APP/Contents/MacOS/refbench"
    cp "$LAUNCHER" "$APP/Contents/MacOS/RefBenchLauncher"
    chmod +x "$APP/Contents/MacOS/refbench" "$APP/Contents/MacOS/RefBenchLauncher"

    if [[ -n "$SIGN_IDENTITY" ]]; then
        codesign --force --options runtime --timestamp --sign "$SIGN_IDENTITY" \
            "$APP/Contents/MacOS/refbench"
        codesign --force --options runtime --timestamp --sign "$SIGN_IDENTITY" \
            "$APP/Contents/MacOS/RefBenchLauncher"
        codesign --force --options runtime --timestamp --sign "$SIGN_IDENTITY" \
            "$APP"
    fi
    echo "built $APP"
fi

if [[ "$MAKE_ZIP" -eq 1 ]]; then
    ZIP_PATH="$OUT_DIR/RefBench.app.zip"
    rm -f "$ZIP_PATH"
    ditto -c -k --keepParent "$APP" "$ZIP_PATH"
    echo "built $ZIP_PATH"
fi
