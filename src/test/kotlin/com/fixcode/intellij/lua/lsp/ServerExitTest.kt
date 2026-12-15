package com.fixcode.intellij.lua.lsp

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class ServerExitTest {
    @Test
    fun classifiesWindowsAndUnixExitCodes() {
        assertEquals(ServerExit.Kind.NORMAL, ServerExit.classify(0, null).kind)
        assertEquals(ServerExit.Kind.KILLED, ServerExit.classify(1, null).kind)
        assertEquals(ServerExit.Kind.KILLED, ServerExit.classify(137, null).kind)
        assertEquals(ServerExit.Kind.STACK_OVERFLOW, ServerExit.classify(0xC00000FD.toInt(), null).kind)
        assertEquals(ServerExit.Kind.ABORT, ServerExit.classify(0xC0000409.toInt(), null).kind)
        assertEquals(ServerExit.Kind.ABORT, ServerExit.classify(134, null).kind)
        assertEquals(ServerExit.Kind.ACCESS_VIOLATION, ServerExit.classify(0xC0000005.toInt(), null).kind)
        assertEquals(ServerExit.Kind.OUT_OF_MEMORY, ServerExit.classify(0xC0000017.toInt(), null).kind)
        assertEquals(ServerExit.Kind.PANIC, ServerExit.classify(101, null).kind)
        assertEquals(ServerExit.Kind.UNKNOWN, ServerExit.classify(42, null).kind)
        assertEquals(ServerExit.Kind.UNKNOWN, ServerExit.classify(null, null).kind)
    }

    @Test
    fun stderrClueWinsOverExitCode() {
        val exit = ServerExit.classify(0xC0000409.toInt(), StderrClue(ServerExit.Kind.OUT_OF_MEMORY))
        assertEquals(ServerExit.Kind.OUT_OF_MEMORY, exit.kind)
        assertEquals("内存不足，退出码 0xC0000409", exit.describe())
        assertTrue(exit.kind.crash)
        assertFalse(ServerExit.classify(1, null).kind.crash)
    }

    @Test
    fun parsesStderrClues() {
        assertEquals(
            StderrClue(ServerExit.Kind.STACK_OVERFLOW, "D:/p/a.lua"),
            StderrClue.parse("emmylua_ls: stack overflow, last file on this thread: D:/p/a.lua"),
        )
        assertEquals(
            ServerExit.Kind.STACK_OVERFLOW,
            StderrClue.parse("thread 'tokio-runtime-worker' has overflowed its stack")?.kind,
        )
        assertEquals(ServerExit.Kind.OUT_OF_MEMORY, StderrClue.parse("memory allocation of 1048576 bytes failed")?.kind)
        assertEquals(ServerExit.Kind.PANIC, StderrClue.parse("thread 'main' panicked at src/x.rs:1:2:")?.kind)
        assertNull(StderrClue.parse("Server shutting down."))
    }

    @Test
    fun stderrLogKeepsTheOverflowFileAndForgetsOldClues() {
        var now = 1_000L
        val log = EmmyLuaStderrLog { now }
        log.append("emmylua_ls: stack overflow, last file on this thread: a.lua\n")
        log.append("thread 'x' has overflowed its stack\nfatal runtime error: stack overflow\n")
        assertEquals(StderrClue(ServerExit.Kind.STACK_OVERFLOW, "a.lua"), log.recentClue())
        assertEquals(3, log.tail().size)
        now += 10_000
        assertNull(log.recentClue())
    }

    @Test
    fun crashLoopGuardStopsAtTheThirdExitWithinTheWindow() {
        var now = 0L
        val guard = CrashLoopGuard(maxExits = 3, windowMs = 600_000L) { now }
        assertTrue(guard.recordExit())
        now += 60_000
        assertTrue(guard.recordExit())
        now += 60_000
        assertFalse(guard.recordExit())
        assertEquals(3, guard.recentExits())
        guard.reset()
        assertTrue(guard.recordExit())
    }

    @Test
    fun crashLoopGuardForgetsOldExits() {
        var now = 0L
        val guard = CrashLoopGuard(maxExits = 3, windowMs = 600_000L) { now }
        assertTrue(guard.recordExit())
        assertTrue(guard.recordExit())
        now += 600_000
        assertTrue(guard.recordExit())
        assertEquals(1, guard.recentExits())
    }

    @Test
    fun readsPingFlagsFromEitherResultShape() {
        assertTrue(EmmyLuaServerRecovery.flag(mapOf("alive" to true, "loading" to true), "loading"))
        assertFalse(EmmyLuaServerRecovery.flag(mapOf("alive" to true, "loading" to false), "loading"))
        val json = com.google.gson.JsonObject().apply { addProperty("loading", true) }
        assertTrue(EmmyLuaServerRecovery.flag(json, "loading"))
        assertFalse(EmmyLuaServerRecovery.flag(null, "loading"))
    }
}
