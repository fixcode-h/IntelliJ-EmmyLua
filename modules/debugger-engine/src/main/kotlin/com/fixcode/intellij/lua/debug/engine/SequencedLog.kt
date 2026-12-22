package com.fixcode.intellij.lua.debug.engine

import java.util.concurrent.atomic.AtomicLong

/**
 * 定长的带序号记录（输出、Probe 命中）。线程安全：会话线程写，MCP 线程按 sinceSeq 读。
 *
 * 序号整个进程共用一个计数：几个会话的记录合在一起看时先后和游标才对得上，会话重启后拿着旧游标也不会漏掉新会话的记录。
 */
class SequencedLog<T>(private val capacity: Int) {
    private val items = ArrayDeque<Sequenced<T>>()

    @Synchronized
    fun add(value: T, timeMillis: Long = System.currentTimeMillis()): Sequenced<T> {
        val item = Sequenced(nextSeq.getAndIncrement(), timeMillis, value)
        items.addLast(item)
        while (items.size > capacity) items.removeFirst()
        return item
    }

    /** seq 大于 [sinceSeq] 的记录，最多 [limit] 条（从旧到新）。 */
    @Synchronized
    fun since(sinceSeq: Long = 0, limit: Int = Int.MAX_VALUE): List<Sequenced<T>> =
        items.asSequence().filter { it.seq > sinceSeq }.take(limit).toList()

    /** 最新的 [limit] 条（从旧到新）。 */
    @Synchronized
    fun latest(limit: Int): List<Sequenced<T>> = items.takeLast(limit)

    private companion object {
        val nextSeq = AtomicLong(1)
    }
}
