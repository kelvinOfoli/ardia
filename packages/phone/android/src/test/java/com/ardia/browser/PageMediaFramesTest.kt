package com.ardia.browser

import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class PageMediaFramesTest {
    private fun heard(frames: PageMediaFrames<String>, reply: String, body: String, now: Long) {
        frames.heard(PageMediaMessage.parse(PageMediaScript.PREFIX + body)!!, reply, now, now.toDouble())
    }

    private fun order(frames: PageMediaFrames<String>, command: String, seconds: Double? = null): Pair<String, JSONObject>? =
        frames.order(command, seconds)?.let { it.reply to JSONObject(it.message.removePrefix(PageMediaScript.PREFIX)) }

    @Test
    fun commandsGoToTheFrameWhoseMediaThePageShows() {
        val frames = PageMediaFrames<String>()
        heard(frames, "top", """{"type":"hello","token":"aaaaaaaa"}""", 1)
        heard(frames, "top", """{"type":"media","token":"aaaaaaaa","state":"paused","duration":60,"plays":1}""", 2)
        heard(frames, "player", """{"type":"media","token":"bbbbbbbb","state":"playing","duration":900,"plays":1,"canNext":true}""", 3)
        val play = order(frames, "pause")!!
        assertEquals("player", play.first)
        assertEquals("bbbbbbbb", play.second.getString("token"))
        assertEquals("pause", play.second.getString("name"))
        assertEquals("player", order(frames, "next")!!.first)
        assertNull(order(frames, "previous"))
        heard(frames, "player", """{"type":"media","token":"bbbbbbbb","state":"none","plays":1}""", 4)
        assertEquals("top", order(frames, "play")!!.first)
        heard(frames, "top", """{"type":"media","token":"aaaaaaaa","state":"none"}""", 5)
        assertNull(order(frames, "play"))
    }

    @Test
    fun onlyOfferedSkipsAndKnownCommandsAreSent() {
        val frames = PageMediaFrames<String>()
        heard(frames, "top", """{"type":"media","token":"aaaaaaaa","state":"playing","duration":60,"plays":1}""", 1)
        assertEquals(-15, order(frames, "skip", -15.0)!!.second.getInt("seconds"))
        assertEquals(30, order(frames, "skip", 30.0)!!.second.getInt("seconds"))
        for (seconds in listOf(null, 0.0, 14.9, 45.0, Double.NaN, Double.POSITIVE_INFINITY)) assertNull("$seconds", order(frames, "skip", seconds))
        for (command in listOf("pictureInPicture", "leavePictureInPicture", "depart", "leave", "keepPlaying", "returned", "sync", "")) assertNull(command, order(frames, command))
        assertEquals(setOf("token", "name"), order(frames, "play")!!.second.keys().asSequence().toSet())
    }

    @Test
    fun theNewestPlayingSessionWinsAndAPausedOneKeepsWhenItPaused() {
        val frames = PageMediaFrames<String>()
        heard(frames, "a", """{"type":"media","token":"aaaaaaaa","state":"playing","plays":1}""", 10)
        heard(frames, "b", """{"type":"media","token":"bbbbbbbb","state":"playing","plays":1}""", 20)
        heard(frames, "a", """{"type":"media","token":"aaaaaaaa","state":"playing","plays":1,"position":5}""", 30)
        assertEquals("bbbbbbbb", frames.best()!!.report.token)
        heard(frames, "b", """{"type":"media","token":"bbbbbbbb","state":"paused","plays":1}""", 40)
        heard(frames, "b", """{"type":"media","token":"bbbbbbbb","state":"paused","plays":1,"position":3}""", 50)
        assertEquals("aaaaaaaa", frames.best()!!.report.token)
        frames.heard(PageMediaMessage.parse(PageMediaScript.PREFIX + """{"type":"media","token":"aaaaaaaa","state":"none"}""")!!, "a", 60, 60.0)
        assertEquals(40L, frames.best()!!.pausedAt)
        assertEquals(20L, frames.best()!!.startedAt)
    }
}
