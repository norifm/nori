import Foundation

@main
struct WidgetProgressTest {
    static func main() {
        // Two copies received different snapshots of the same track at double speed.
        let earlier = snapshot(position: 2_000, at: 11_000)
        let later = snapshot(position: 8_000, at: 14_000)
        let start = Date(timeIntervalSince1970: 10)
        precondition(earlier.progressInterval == start...start.addingTimeInterval(6))
        precondition(later.progressInterval == earlier.progressInterval)

        // A muted guest sees the host's playhead, but the button still offers Play.
        precondition(snapshot(playing: false).progressInterval == earlier.progressInterval)
        // Paused, buffering or closed: the desktop says the clock stands still.
        let still = snapshot(clockRunning: false)
        precondition(still.progressInterval == nil && still.progressFraction == 0.5)
        precondition(snapshot(speed: 0).progressInterval == nil)
        precondition(snapshot(duration: 0).progressInterval == nil)
    }

    private static func snapshot(position: Int64 = 6_000, at: Int64 = 13_000, playing: Bool = true,
                                 clockRunning: Bool = true, speed: Float = 2, duration: Int64 = 12_000) -> NowPlayingSnapshot {
        NowPlayingSnapshot(title: "", artist: "", album: "", albumId: nil, source: nil,
                           coverFile: nil, playing: playing, clockRunning: clockRunning, durationMs: duration,
                           positionMs: position, positionAtMs: at, speed: speed, favorite: false,
                           remoteDevice: nil, coverLook: nil)
    }
}
