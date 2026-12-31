import SwiftUI

/// What the downloads are doing, for the rings on the rows, the Downloads page's card and the queue. Read while
/// any are under way and the app is in front.
@MainActor @Observable final class Downloads {
    static let shared = Downloads()

    struct Mark: Equatable {
        enum Phase: String { case downloading = "Downloading", failed = "Failed", done = "Done", lyrics = "FindingLyrics", analysing = "Analysing", beats = "DetectingBeats", queued = "Queued" }
        let phase: Phase
        /// Whole percent (-1 unknown), bytes a second (0 unknown) and seconds left (-1 unknown), while it arrives.
        var percent = -1, speed = 0, left = -1

        /// Saved, with its lyrics or its analysis still to come.
        var processing: Bool { [.lyrics, .analysing, .beats].contains(phase) }
        /// How much of the ring is closed; nil where nobody knows.
        var share: Double? { percent < 0 ? nil : Double(percent) / 100 }
    }

    /// What runs: a batch's songs arriving, or saved ones worked on.
    struct Head: Equatable {
        let title: String
        let pace: String
        let share: Double
        /// It waits for a network.
        let held: Bool
        let working: Bool
    }

    /// By a song's key. Those done are only the ones finished since the pages were last read, which say so themselves.
    private(set) var marks: [String: Mark] = [:]
    /// The songs whose download failed: apart, as every row asks and these seldom change.
    private(set) var failures: Set<String> = []
    private(set) var head: Head?
    private(set) var waiting = 0
    private(set) var failed = 0
    /// Stopping them all asks first.
    private(set) var asks = false
    /// Counts songs moving on: one started, was saved, failed or left.
    private(set) var turn = 0
    private(set) var read = false
    @ObservationIgnored private var automatic = false
    @ObservationIgnored private var since: Int64 = 0

    /// Anything to show over the downloaded music.
    var active: Bool { head != nil || waiting > 0 || failed > 0 }

    /// Follows them until nothing is left to wait for; asked again as downloads start or stop.
    func follow() async {
        marks = marks.filter { $0.value.phase != .done }
        var ran = false
        while !Task.isCancelled {
            guard let now = (try? await Ask.downloading(since: since).answer()) as? [String: Any], !Task.isCancelled else { return }
            take(now)
            guard head != nil || waiting > 0 else { break }
            // Nothing moves until the session says so, which follows them anew.
            if head?.held == true {
                if ran { Nori.shared.downloadsChanged() }
                return
            }
            ran = true
            try? await Task.sleep(for: .milliseconds(500))
        }
        guard !Task.isCancelled else { return }
        Nori.shared.workEnded()
        // The pages say what is downloaded now.
        if ran { Nori.shared.downloadsChanged() }
    }

    func forget() {
        (marks, failures, head, waiting, failed, read, since) = ([:], [], nil, 0, 0, false, 0)
    }

    private func take(_ d: [String: Any]) {
        since = (d["now"] as? NSNumber)?.int64Value ?? since
        // One seen being worked on was saved before: the library says no more of it once it is done.
        var all = marks.filter { $0.value.phase == .done || $0.value.processing }.mapValues { _ in Mark(phase: .done) }
        for (key, raw) in d["marks"] as? [String: [String: Any]] ?? [:] {
            guard let phase = Mark.Phase(rawValue: raw["phase"] as? String ?? "") else { continue }
            let facts = raw["facts"] as? [Int] ?? []
            all[key] = Mark(phase: phase, percent: facts[safe: 0] ?? -1, speed: facts[safe: 1] ?? 0, left: facts[safe: 2] ?? -1)
        }
        let counts = (d["waiting"] as? Int ?? 0, d["failed"] as? Int ?? 0)
        let auto = d["automatic"] as? Bool == true
        let moved = auto != automatic || counts != (waiting, failed) || all.mapValues(\.phase) != marks.mapValues(\.phase)
        automatic = auto
        let next = (d["head"] as? [String: Any]).map(Downloads.head)
        if all != marks { marks = all }
        let fell = Set(all.filter { $0.value.phase == .failed }.keys)
        if fell != failures { failures = fell }
        if (next == nil) != (head == nil) || (counts.0 + counts.1 == 0) != (waiting + failed == 0) {
            withAnimation(read ? Theme.shared.motion : nil) { (head, waiting, failed) = (next, counts.0, counts.1) }
        } else {
            if next != head { head = next }
            if counts != (waiting, failed) { (waiting, failed) = counts }
        }
        asks = d["asks"] as? Bool ?? false
        if moved, read { turn += 1 }
        read = true
    }

    private static func head(_ d: [String: Any]) -> Head {
        let n = { (key: String) in d[key] as? Int ?? 0 }, share = Double(min(max(n("permille"), 0), 1000)) / 1000
        let left = Say.timeLeft(n("eta"))
        guard d["total"] != nil else { return Head(title: Say.work(d).title, pace: left, share: share, held: false, working: true) }
        let held = d["held"] as? Bool ?? false
        return Head(title: held ? L("Waiting for a network") : LF("%lld of %lld", n("position"), n("total")), pace: [Say.speed(n("bps")), left].filter { !$0.isEmpty }.joined(separator: " · "), share: share, held: held, working: false)
    }

    /// The title over the downloads: what runs, else how many wait, else how many failed.
    var title: String { head?.title ?? (waiting > 0 ? LF("%lld to go", waiting) : LF("%lld failed", failed)) }

    func stopAll() {
        let go = { Ask(name: .downloadsStopAll).go() }
        guard asks else { return go() }
        Nori.shared.question = Question(title: L("Stop all downloads?"), text: LP("stop_all_text", waiting + failed, "%d song that has not finished downloading leaves the queue. Songs already downloaded stay.", "%d songs that have not finished downloading leave the queue. Songs already downloaded stay."),
                                        yes: L("Stop all"), no: Say.cancel, destructive: true, accepted: go)
    }

    func retryAll() { Ask(name: .downloadsRetryFailed).go() }
}

extension Say {
    /// "45 s left", "12:34 left"; nothing when nobody knows.
    static func timeLeft(_ seconds: Int) -> String { seconds < 0 ? "" : seconds < 60 ? LF("%lld s left", seconds) : LF("%@ left", Fmt.clock(ms: seconds * 1000)) }
    static func speed(_ bytes: Int) -> String { bytes > 0 ? Fmt.bytes(bytes) + L("/s") : "" }
}
