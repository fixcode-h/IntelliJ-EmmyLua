package com.fixcode.intellij.lua.lsp

import java.util.concurrent.CompletableFuture
import java.util.concurrent.ConcurrentHashMap

/** 请求还没回来，服务器就停了（崩溃、重启、被关掉）。 */
class ServerStoppedException : RuntimeException("emmylua_ls 停止或正在重启")

/**
 * 随服务器起停的一条连接：起来时换成新的，停了就断开，断开时还没回的请求马上失败。
 *
 * 进程没了以后 LSP4J 不会结束已经发出去的请求，等它们的地方会一直等下去；LSP4IJ 重启服务器又复用同一个 wrapper，
 * 只看 wrapper 的状态分不出手里的连接是不是上一个进程的。这里按「第几次连接」认，不依赖 LSP4IJ。
 */
internal class ServerLink<C : Any> {
    private class Session<C : Any>(val connection: C) {
        private val pending = ConcurrentHashMap.newKeySet<CompletableFuture<*>>()

        @Volatile
        private var closed = false

        fun <T> track(request: CompletableFuture<T>): CompletableFuture<T> {
            pending.add(request)
            request.whenComplete { _, _ -> pending.remove(request) }
            if (closed) request.completeExceptionally(ServerStoppedException())
            return request
        }

        fun close() {
            closed = true
            pending.toList().forEach { it.completeExceptionally(ServerStoppedException()) }
        }
    }

    private var attempt = 0

    @Volatile
    private var session: Session<C>? = null

    /** 现在连着的；没有就是 null。 */
    val current: C? get() = session?.connection

    /** 服务器起来了，[connecting] 给出它的连接；给出之前又停了的话作废。 */
    fun connect(connecting: CompletableFuture<C?>) {
        val mine = drop()
        connecting.whenComplete { connection, _ ->
            if (connection != null) synchronized(this) {
                if (mine == attempt) session = Session(connection)
            }
        }
    }

    fun disconnect() {
        drop()
    }

    private fun drop(): Int {
        val old: Session<C>?
        val mine: Int
        synchronized(this) {
            old = session
            session = null
            mine = ++attempt
        }
        old?.close()
        return mine
    }

    /** 在现在的连接上发请求；没连着、[request] 不发都是 null。服务器停了，返回的 future 以 [ServerStoppedException] 结束。 */
    fun <T> send(request: (C) -> CompletableFuture<T>?): CompletableFuture<T>? {
        val on = session ?: return null
        return request(on.connection)?.let { on.track(it) }
    }
}
