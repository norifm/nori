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

        let paused = snapshot(playing: false)
        // A muted guest sees the host's playhead, but the button still offers Play.
        var json = try! JSONSerialization.jsonObject(with: JSONEncoder().encode(paused)) as! [String: Any]
        json["clockRunning"] = true
        let muted = try! JSONDecoder().decode(NowPlayingSnapshot.self, from: JSONSerialization.data(withJSONObject: json))
        precondition(!muted.playing && muted.progressInterval == earlier.progressInterval)
        precondition(paused.progressInterval == nil && paused.progressFraction == 0.5)
        precondition(snapshot(buffering: true).progressInterval == nil)
        precondition(snapshot(speed: 0).progressInterval == nil)
        precondition(snapshot(duration: 0).progressInterval == nil)
    }

    private static func snapshot(position: Int64 = 6_000, at: Int64 = 13_000, playing: Bool = true,
                                 buffering: Bool = false, speed: Float = 2, duration: Int64 = 12_000) -> NowPlayingSnapshot {
        NowPlayingSnapshot(songId: "track", title: "", artist: "", album: "", albumId: nil, source: nil,
                           coverFile: nil, playing: playing, buffering: buffering, durationMs: duration,
                           positionMs: position, positionAtMs: at, speed: speed, favorite: false,
                           remoteDevice: nil, coverLook: nil)
    }
}
