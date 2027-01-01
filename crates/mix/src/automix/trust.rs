//! How far the singer remover is relied on: every number that is to be set anew, from measurements, once its network
//! changes.

/// Of the voice the network finds, how much is taken out. The network is a little shy, and what is left of a singer is heard
/// more than what is missing of the music: on test songs the singer goes down by 8 dB more for 0.3 dB of the music.
#[cfg_attr(not(any(test, feature = "voice-mute")), allow(dead_code))]
pub(super) const TAKEN: f32 = 1.1;
/// A singer taken out of the next song's opening is planned with as this much quieter, dB.
pub(super) const OPENING_DB: f64 = 20.0;
/// And one taken out of the old song's ending, which is harder: more plays with them there.
pub(super) const ENDING_DB: f64 = 11.0;
/// The old song goes over to itself without its singer only where they are this far under it, dB: whatever is left of a
/// voice there is not heard to change.
pub(super) const REST_DB: f32 = 16.0;
