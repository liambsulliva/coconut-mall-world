import AppKit
import CoreGraphics
import Vision
import Darwin

alarm(30)

guard CGPreflightScreenCaptureAccess() else {
    FileHandle.standardError.write(Data("Screen Recording permission is required for window capture.\n".utf8))
    exit(2)
}
let pid = Int(CommandLine.arguments[1])!
let path = CommandLine.arguments[2]
let windows = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements], kCGNullWindowID) as? [[String: Any]] ?? []
guard let window = windows.first(where: {
    $0[kCGWindowOwnerPID as String] as? Int == pid && $0[kCGWindowLayer as String] as? Int == 0
}), let id = window[kCGWindowNumber as String] as? Int else { exit(3) }
let capture = Process()
capture.executableURL = URL(fileURLWithPath: "/usr/sbin/screencapture")
capture.arguments = ["-x", "-o", "-l", String(id), path]
try capture.run()
capture.waitUntilExit()
guard capture.terminationStatus == 0 else { exit(4) }
let request = VNRecognizeTextRequest()
request.recognitionLevel = .accurate
try VNImageRequestHandler(url: URL(fileURLWithPath: path)).perform([request])
for line in request.results ?? [] {
    if let text = line.topCandidates(1).first { print(text.string) }
}
