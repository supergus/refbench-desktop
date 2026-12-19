# RefBench.app for macOS

The default bundle is the native `refbench-app` GUI. It is pure Rust (`egui` / `eframe` with the glow renderer), with no WebView and no JavaScript. Audio stays on the machine. Double-click, Open With, folder drop, and file drop all land in that window.

`RefBenchLauncher.swift` remains available for a CLI-only bundle (`--cli`). That AppKit wrapper accepts double-click, Open With, and drag-and-drop, then opens Terminal on the bundled `refbench` binary.

The launcher source is [`RefBenchLauncher.swift`](RefBenchLauncher.swift). It locates `RefBench.app/Contents/MacOS/refbench`, shell-quotes dropped paths, writes a temporary `.command` file, and opens that file with Terminal. It imports AppKit and Foundation only.

On Windows, drag-and-drop pauses with `Press Enter to close...`. On macOS the CLI does not pause, so a normal `refbench mix.wav` in an existing terminal returns immediately. The `.command` script waits for Enter after a file drop so the Terminal window stays open. A double-click runs `refbench` with no arguments; that path already shows the interactive sign-in menu.

## Build locally

From the repository root on macOS, with Xcode or the Command Line Tools installed:

```bash
cargo build --release -p refbench-app
packaging/macos/build_app_bundle.sh
open dist/macos/RefBench.app
```

CLI-only wrapper:

```bash
cargo build --release -p refbench-cli
packaging/macos/build_app_bundle.sh --cli target/release/refbench
```

Useful flags:

```bash
packaging/macos/build_app_bundle.sh --arch arm64
packaging/macos/build_app_bundle.sh --arch x86_64
packaging/macos/build_app_bundle.sh --arch universal --cli path/to/universal/refbench
packaging/macos/build_app_bundle.sh --out /tmp/refbench-app --zip
```

`--arch universal` builds a universal launcher. Pass a universal `refbench` binary with `--cli` (for example after `lipo -create` of arm64 and x86_64 release builds).

Drop a `.wav`, `.aiff`, or `.flac` file, several stems, or a folder onto `RefBench.app`, or double-click the app to open the GUI.

## Sign and notarize

When a Developer ID Application certificate is ready:

```bash
packaging/macos/build_app_bundle.sh \
  --sign "Developer ID Application: YOUR NAME (TEAMID)" \
  --zip
```

That signs the inner GUI binary (or the CLI plus `RefBenchLauncher`), then `RefBench.app`, each with `--options runtime --timestamp`.

Submit, wait, and staple:

```bash
xcrun notarytool submit dist/macos/RefBench.app.zip \
  --apple-id "YOU@example.com" \
  --team-id "TEAMID" \
  --password "app-specific-password" \
  --wait

xcrun stapler staple dist/macos/RefBench.app
xcrun stapler validate dist/macos/RefBench.app
spctl --assess --type execute --verbose dist/macos/RefBench.app
```

`notarytool` can also use a stored keychain profile (`--keychain-profile`) instead of the Apple ID flags above.
