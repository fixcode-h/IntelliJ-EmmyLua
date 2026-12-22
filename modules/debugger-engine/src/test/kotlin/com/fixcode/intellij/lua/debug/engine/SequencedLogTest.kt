package com.fixcode.intellij.lua.debug.engine

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class SequencedLogTest {
    @Test
    fun `按游标往后取最旧的几条`() {
        val log = SequencedLog<Int>(100)
        val items = (1..10).map { log.add(it) }
        assertEquals(listOf(4, 5, 6), log.since(items[2].seq, 3).map { it.value })
        assertEquals(emptyList<Int>(), log.since(items.last().seq).map { it.value })
    }

    @Test
    fun `最新的几条从旧到新排`() {
        val log = SequencedLog<Int>(5)
        (1..10).forEach { log.add(it) }
        assertEquals(listOf(8, 9, 10), log.latest(3).map { it.value })
        assertEquals(listOf(6, 7, 8, 9, 10), log.latest(50).map { it.value })
    }

    @Test
    fun `后开的会话序号接着前面的`() {
        val old = SequencedLog<Int>(10)
        val cursor = old.add(1).seq
        val fresh = SequencedLog<Int>(10)
        assertTrue(fresh.add(2).seq > cursor)
        assertEquals(listOf(2), fresh.since(cursor).map { it.value })
    }
}
