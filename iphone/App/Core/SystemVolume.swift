import MediaPlayer
import UIKit

/// The system volume slider, kept in the window so it stays connected to the output route. Hidden, as one
/// that counts as shown would take the place of the system's volume popup.
final class SystemVolume {
    private let view = MPVolumeView(frame: CGRect(x: -200, y: -200, width: 100, height: 40))

    init(in window: UIWindow) {
        view.isHidden = true
        view.isUserInteractionEnabled = false
        window.addSubview(view)
        view.layoutIfNeeded()
    }

    func set(_ fraction: Float) {
        guard let slider = view.subviews.lazy.compactMap({ $0 as? UISlider }).first else { return }
        slider.setValue(min(1, max(0, fraction)), animated: false)
        slider.sendActions(for: .valueChanged)
    }
}
