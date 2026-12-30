package dev.nori.music

/** Memory freed on the native heap (crates/android/src/heap.rs). */
object NativeHeap {
    init { System.loadLibrary("norimusic") }

    /** Hands what is free back to the system, once after much of it was freed. A few milliseconds; off the main thread. */
    @JvmStatic external fun giveBack()
}
