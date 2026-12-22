package com.fixcode.intellij.lua.lsp

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.util.concurrent.CompletableFuture
import java.util.concurrent.ExecutionException

/** 服务器连接随进程起停：不留旧进程的连接，停了还没回的请求马上失败。 */
class ServerLinkTest {
    private val link = ServerLink<String>()

    private fun connected(name: String) = link.connect(CompletableFuture.completedFuture(name))

    private fun stopped(request: CompletableFuture<*>): Boolean = try {
        request.getNow(null)
        false
    } catch (e: java.util.concurrent.CompletionException) {
        e.cause is ServerStoppedException
    }

    @Test
    fun `没连上时不发请求`() {
        assertNull(link.current)
        assertNull(link.send { CompletableFuture.completedFuture(1) })
    }

    @Test
    fun `连上后请求发到这个连接`() {
        connected("a")
        assertEquals("a", link.current)
        assertEquals("a!", link.send { CompletableFuture.completedFuture("$it!") }?.get())
    }

    @Test
    fun `服务器停了还没回的请求马上失败`() {
        connected("a")
        val request = checkNotNull(link.send { CompletableFuture<String>() })
        assertFalse(request.isDone)
        link.disconnect()
        assertNull(link.current)
        assertTrue(stopped(request))
    }

    @Test
    fun `重启后换成新连接旧请求不留`() {
        connected("a")
        val old = checkNotNull(link.send { CompletableFuture<String>() })
        connected("b")
        assertTrue(stopped(old))
        assertEquals("b", link.current)
        val fresh = checkNotNull(link.send { CompletableFuture<String>() })
        assertFalse(fresh.isDone)
    }

    @Test
    fun `连上之前又停了的连接作废`() {
        val slow = CompletableFuture<String?>()
        link.connect(slow)
        assertNull(link.current)
        link.disconnect()
        slow.complete("a")
        assertNull(link.current)
    }

    @Test
    fun `两次启动只认后一次`() {
        val first = CompletableFuture<String?>()
        link.connect(first)
        connected("b")
        first.complete("a")
        assertEquals("b", link.current)
    }

    @Test
    fun `取不到连接时保持断开`() {
        link.connect(CompletableFuture.completedFuture(null))
        assertNull(link.current)
        link.connect(CompletableFuture.failedFuture(IllegalStateException()))
        assertNull(link.current)
    }

    @Test
    fun `服务器回的错误原样给出`() {
        connected("a")
        val request = checkNotNull(link.send { CompletableFuture.failedFuture<String>(IllegalStateException("x")) })
        link.disconnect()
        val cause = runCatching { request.get() }.exceptionOrNull() as ExecutionException
        assertTrue(cause.cause is IllegalStateException)
    }

    @Test
    fun `不发的请求给空`() {
        connected("a")
        assertNull(link.send<String> { null })
    }
}
