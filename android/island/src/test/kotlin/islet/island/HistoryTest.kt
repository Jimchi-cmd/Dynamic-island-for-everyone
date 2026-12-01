package islet.island

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertTrue

class HistoryTest {
    @Test
    fun the_island_remembers_the_last_hour_newest_first() {
        val i = Island()
        i.pop(Pop.Note("note:a", "WhatsApp", "Sam", "Lunch?\nAt one"), 0)
        i.pop(Pop.Note("note:a", "WhatsApp", "Sam", "Lunch?\nAt one"), 1_000)
        i.pop(Pop.Song("Midnight Drive", "The Example Band"), 2_000)
        i.pop(Pop.Charging(80, true), 3_000)
        i.put(Live.Call("call:1", "Mum", "Phone", true, 0), 4_000)
        i.put(Live.Call("call:1", "Mum", "Phone", false, 4_500), 5_000)
        val all = i.past.recent(6_000)
        assertEquals(listOf("Mum", "Midnight Drive", "Sam"), all.map { it.title }, "no repeats, nothing about the charger")
        assertEquals("Lunch?", all.last().detail)
        assertEquals("note:a", all.last().key)
        // An hour on, it's gone; memory only, never more than 40.
        assertTrue(i.past.recent(5_000 + History.KEEP_MS + 1).isEmpty())
        repeat(60) { n -> i.pop(Pop.Song("Song $n", ""), 10_000_000L + n) }
        assertEquals(History.MAX, i.past.recent(10_000_100).size)
        assertEquals("4 min", History.ago(4 * 60_000 + 5_000))
    }

    @Test
    fun control_centres_bell_opens_it_and_back_returns() {
        val i = Island()
        i.longPress()
        assertEquals(Scene.Controls, i.scene(0))
        i.showHistory()
        assertEquals(Scene.History, i.scene(0))
        assertTrue(i.isOpen)
        // Scrolling stays within the list.
        repeat(12) { n -> i.pop(Pop.Song("Song $n", ""), n.toLong()) }
        i.scrollHistory(5, 5, 20)
        assertEquals(5, i.historyScroll)
        i.scrollHistory(50, 5, 20)
        assertEquals(7, i.historyScroll)
        i.scrollHistory(-50, 5, 20)
        assertEquals(0, i.historyScroll)
        i.back()
        assertEquals(Scene.Controls, i.scene(0))
        // From the clock card, back goes to the clock card; a tap closes it.
        i.close(0)
        i.tap(0)
        i.tap(0)
        i.showHistory()
        i.tap(0)
        assertFalse(i.isOpen)
    }
}
