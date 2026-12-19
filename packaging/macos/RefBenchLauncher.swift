// Tiny AppKit wrapper so Finder and the Dock can open RefBench.app.
// Double-click and dropped audio files are handed to the bundled refbench CLI
// in Terminal. This file imports no networking frameworks and makes no network calls.

import AppKit
import Foundation

final class LauncherDelegate: NSObject, NSApplicationDelegate {
    private var droppedFiles: [URL] = []
    private var handedOff = false

    func application(_ application: NSApplication, open urls: [URL]) {
        droppedFiles.append(contentsOf: urls)
    }

    func application(_ sender: NSApplication, openFile filename: String) -> Bool {
        droppedFiles.append(URL(fileURLWithPath: filename))
        return true
    }

    func application(_ sender: NSApplication, openFiles filenames: [String]) {
        droppedFiles.append(contentsOf: filenames.map { URL(fileURLWithPath: $0) })
        sender.reply(toOpenOrPrint: .success)
    }

    func applicationDidFinishLaunching(_ notification: Notification) {
        // kAEOpenDocuments can arrive just after launch. Wait one turn of the run loop.
        DispatchQueue.main.async { [weak self] in
            self?.handOffToTerminal()
        }
    }

    private func handOffToTerminal() {
        guard !handedOff else { return }
        handedOff = true

        guard let cli = bundledCLI() else {
            fputs("RefBenchLauncher: missing Contents/MacOS/refbench\n", stderr)
            NSApp.terminate(nil)
            return
        }

        do {
            let command = try writeCommandFile(cli: cli, files: uniqueFileURLs(droppedFiles))
            openInTerminal(command)
        } catch {
            fputs("RefBenchLauncher: \(error)\n", stderr)
        }
        NSApp.terminate(nil)
    }
}

private func uniqueFileURLs(_ urls: [URL]) -> [URL] {
    var seen = Set<String>()
    var result: [URL] = []
    for url in urls where url.isFileURL {
        let path = url.standardizedFileURL.path
        if seen.insert(path).inserted {
            result.append(URL(fileURLWithPath: path))
        }
    }
    return result
}

private func bundledCLI() -> URL? {
    guard let executable = Bundle.main.executableURL else { return nil }
    let cli = executable.deletingLastPathComponent().appendingPathComponent("refbench")
    return FileManager.default.isExecutableFile(atPath: cli.path) ? cli : nil
}

private func shellQuote(_ value: String) -> String {
    "'" + value.replacingOccurrences(of: "'", with: "'\\''") + "'"
}

private func writeCommandFile(cli: URL, files: [URL]) throws -> URL {
    let invocation = ([cli.path] + files.map(\.path)).map(shellQuote).joined(separator: " ")
    var lines = [
        "#!/bin/bash",
        "rm -f -- \"$0\"",
        invocation,
    ]
    if files.isEmpty {
        // Double-click: the CLI menu already waits for Enter.
        lines.append("exit $?")
    } else {
        // Drag-and-drop: the CLI pauses on Windows only, so keep this Terminal window open.
        lines.append("status=$?")
        lines.append("printf '\\nPress Enter to close...'")
        lines.append("read -r _")
        lines.append("exit \"$status\"")
    }

    let url = FileManager.default.temporaryDirectory
        .appendingPathComponent("refbench-\(UUID().uuidString).command")
    try (lines.joined(separator: "\n") + "\n").write(to: url, atomically: true, encoding: .utf8)
    try FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: url.path)
    return url
}

private func openInTerminal(_ command: URL) {
    if NSWorkspace.shared.open(command) {
        return
    }
    let task = Process()
    task.executableURL = URL(fileURLWithPath: "/usr/bin/open")
    task.arguments = ["-a", "Terminal", command.path]
    try? task.run()
    task.waitUntilExit()
}

let app = NSApplication.shared
let delegate = LauncherDelegate()
app.delegate = delegate
app.setActivationPolicy(.accessory)
withExtendedLifetime(delegate) {
    app.run()
}
