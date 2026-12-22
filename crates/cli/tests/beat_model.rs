//! The terminal's optional model can run before a profile or server exists.
#![cfg(feature = "neural-beats")]

use nori_player::automix::neural::RhythmModel;

#[test]
fn offline_model_ignores_silence() {
    let model = RhythmModel::bundled();
    let result = model.track_window(&vec![0.; 22_050 * 10], 22_050, true);
    assert!(result.beats.is_empty() && result.downbeats.is_empty());
}
