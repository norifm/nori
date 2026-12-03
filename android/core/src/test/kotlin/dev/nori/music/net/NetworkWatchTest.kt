package dev.nori.music.net

import org.junit.Assert.assertEquals
import org.junit.Test

class NetworkWatchTest {
    private class Heard : NetworkWatch.Follower<String, String> {
        val said = mutableListOf<String>()
        override fun available(network: String) { said += "up $network" }
        override fun lost(network: String) { said += "lost $network" }
        override fun capabilities(network: String, caps: String) { said += "caps $network $caps" }
    }

    private class Android {
        var callback: NetworkWatch.Follower<String, String>? = null
        var registrations = 0
        val watch = NetworkWatch<String, String>({ registrations++; callback = it }, { callback = null })
    }

    @Test fun registeredOnlyWhileSomethingFollows() {
        val android = Android()
        val http = Heard()
        android.watch.hear(http)
        assertEquals("hearing alone registers nothing", null, android.callback)

        val service = Heard()
        android.watch.follow(service)
        android.callback!!.available("wifi")
        android.callback!!.capabilities("wifi", "unmetered")
        assertEquals(listOf("up wifi", "caps wifi unmetered"), http.said)
        assertEquals(listOf("up wifi", "caps wifi unmetered"), service.said)

        val app = Heard()
        android.watch.follow(app)
        assertEquals("a late follower hears the network up", listOf("up wifi", "caps wifi unmetered"), app.said)
        assertEquals(1, android.registrations)

        android.watch.leave(service)
        assertEquals(true, android.watch.watching)
        android.watch.leave(app)
        assertEquals(null, android.callback)
        assertEquals(false, android.watch.watching)

        android.watch.follow(service)
        assertEquals("what was up before is not told again", listOf("up wifi", "caps wifi unmetered"), service.said)
        assertEquals(2, android.registrations)
    }

    @Test fun aLostNetworkIsNotToldToALateFollower() {
        val android = Android()
        android.watch.follow(Heard())
        android.callback!!.available("wifi")
        android.callback!!.lost("wifi")
        val late = Heard()
        android.watch.follow(late)
        assertEquals(emptyList<String>(), late.said)
    }
}
