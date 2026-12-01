package com.ardia.browser

import java.net.URI
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class PageMediaMessageTest {
    private val fields = listOf("type", "token", "state", "title", "artist", "artwork", "duration", "position", "rate", "plays", "hasVideo", "canPrevious", "canNext", "canPictureInPicture", "inPictureInPicture")
    private val good = JSONObject()
        .put("type", "media").put("token", "abcdef0123").put("state", "playing").put("title", "Song").put("artist", "Band")
        .put("artwork", "https://img.example/a.jpg").put("duration", 200).put("position", 12.5).put("rate", 1).put("plays", 1)
        .put("hasVideo", true).put("canPrevious", false).put("canNext", true).put("canPictureInPicture", true).put("inPictureInPicture", true)

    private fun sink(text: String): Map<String, Any?>? {
        val message = PageMediaMessage.parse(text) ?: return null
        val frames = PageMediaFrames<String>()
        frames.heard(message, "frame", 1, 1_700_000_000_000.0)
        return PageMedia.payload("page-1", isPrivate = true, frame = frames.best(), nowMs = 1_700_000_000_001.0)
    }

    private fun assertCleanAtTheSink(id: String, payload: Map<String, Any?>?) {
        payload ?: return
        assertEquals(id, "pages.media", payload["name"])
        assertEquals(id, "page-1", payload["pageId"])
        assertEquals(id, true, payload["isPrivate"])
        assertTrue(id, payload["state"] in setOf("playing", "paused", "none"))
        if (payload["state"] == "none") return
        for (key in listOf("title", "artist")) {
            val text = payload[key] as String
            assertFalse("$id $key", text.any { it < ' ' || it in '\u007f'..'\u009f' || it == ' ' || it == ' ' })
            assertFalse("$id $key", text.any { Character.getType(it) == Character.FORMAT.toInt() && it != '‍' })
            assertFalse("$id $key", SharedHostileInputs.hasLoneSurrogate(text))
            assertEquals("$id $key", text.trim(), text)
            assertTrue("$id $key", text.codePointCount(0, text.length) <= PageMediaMessage.LONGEST_TEXT)
        }
        (payload["artworkUrl"] as String?)?.let { url ->
            assertTrue("$id artwork $url", Regex("https://[!-~]+").matches(url))
            val parsed = URI(url)
            assertFalse("$id artwork $url", parsed.host.isNullOrEmpty())
            assertNull("$id artwork $url", parsed.rawUserInfo)
        }
        val duration = payload["duration"] as Double?
        duration?.let { assertTrue("$id duration $it", it > 0 && it <= PageMediaMessage.LONGEST_DURATION) }
        val position = payload["position"] as Double
        assertTrue("$id position $position", position.isFinite() && position >= 0 && position <= (duration ?: PageMediaMessage.LONGEST_DURATION))
        val rate = payload["rate"] as Double
        assertTrue("$id rate $rate", rate.isFinite() && rate in 0.0..PageMediaMessage.FASTEST_RATE)
        for (key in listOf("hasVideo", "canPrevious", "canNext")) assertTrue("$id $key", payload[key] is Boolean)
        assertEquals(id, false, payload["canPictureInPicture"])
        assertEquals(id, false, payload["inPictureInPicture"])
    }

    @Test
    fun everySharedHostileValueReachesTheMediaEventCleanOrNotAtAll() {
        val strings = SharedHostileInputs.strings()
        val values = SharedHostileInputs.jsonValues()
        assertTrue("the shared lists loaded", strings.size > 50 && values.size > strings.size)
        for ((id, value) in strings) {
            assertNull("raw/$id", PageMediaMessage.parse(PageMediaScript.PREFIX + value))
            for (field in fields) assertCleanAtTheSink("$field/$id", sink(PageMediaScript.PREFIX + JSONObject(good.toString()).put(field, value)))
            assertCleanAtTheSink("artwork-path/$id", sink(PageMediaScript.PREFIX + JSONObject(good.toString()).put("artwork", "https://img.example/$value")))
            assertCleanAtTheSink("artwork-host/$id", sink(PageMediaScript.PREFIX + JSONObject(good.toString()).put("artwork", "https://$value/a.jpg")))
        }
        for ((id, json) in values) {
            for (field in fields) {
                val text = good.toString().replace(Regex("\"$field\":(\"[^\"]*\"|[^,}]*)"), Regex.escapeReplacement("\"$field\":$json"))
                assertCleanAtTheSink("$field/$id", sink(PageMediaScript.PREFIX + text))
            }
        }
        assertNull(PageMediaMessage.parse(PageMediaScript.PREFIX + JSONObject(good.toString()).put("title", "x".repeat(PageMediaMessage.LONGEST_MESSAGE))))
        assertNull(PageMediaMessage.parse(good.toString()))
        val control = sink(PageMediaScript.PREFIX + good)!!
        assertEquals("playing", control["state"])
        assertEquals("Song", control["title"])
        assertEquals("Band", control["artist"])
        assertEquals("https://img.example/a.jpg", control["artworkUrl"])
        assertEquals(200.0, control["duration"])
        assertEquals(12.5, control["position"])
        assertEquals(true, control["canNext"])
        assertEquals(1_700_000_000_000.0, control["startedAt"])
        assertEquals("Line one two", PageMediaMessage.cleanText("  Line one\u0000‮two\n"))
        assertNull(PageMediaMessage.artwork("http://img.example/a.jpg"))
        assertNull(PageMediaMessage.artwork("https://user:pw@img.example/a.jpg"))
        assertNull(PageMediaMessage.artwork("javascript:alert(1)"))
    }
}
