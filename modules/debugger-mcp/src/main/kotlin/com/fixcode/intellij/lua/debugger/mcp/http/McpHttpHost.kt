package com.fixcode.intellij.lua.debugger.mcp.http

import com.fixcode.intellij.lua.debugger.mcp.protocol.McpServer
import com.sun.net.httpserver.HttpExchange
import com.sun.net.httpserver.HttpServer
import java.io.IOException
import java.net.InetAddress
import java.net.InetSocketAddress
import java.net.URI
import java.net.http.HttpClient
import java.net.http.HttpRequest
import java.net.http.HttpResponse
import java.time.Duration
import java.util.concurrent.ExecutorService
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.ThreadPoolExecutor
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicInteger

/**
 * MCP Streamable HTTP 传输：`POST http://127.0.0.1:<port>/mcp`。
 *
 * 用 JDK 自带的 HttpServer：不引依赖，也不用 IntelliJ 的内置服务器（那个端口不固定，不能写进项目配置给全组用）。
 *
 * 安全（MCP 规范对本地服务器的要求）：只绑 127.0.0.1；Host 头只能是回环地址（防 DNS rebinding）；有 Origin 头时只接受回环来源
 * （防网页脚本跨站调用）。没有令牌：配置要能提交到仓库，安全靠这三条 + IDE 内确认控制。
 *
 * 多个 IDE：请求带项目头（[McpInstances.PROJECT_HEADER]）而项目不在这个 IDE 里（[ownsProject] 为 false）时，
 * 按 [instances] 的登记原样转给开着它的 IDE，会话头一起带过去（同一个客户端之后的请求也都会转到同一处）。
 */
class McpHttpHost(
    private val server: McpServer,
    private val ownsProject: (String) -> Boolean = { true },
    private val instances: McpInstances? = null,
    private val path: String = PATH,
) {
    @Volatile
    private var http: HttpServer? = null
    private var executor: ExecutorService? = null

    /** 实际监听的端口；没启动时 -1。 */
    @Volatile
    var port: Int = -1
        private set

    val isRunning: Boolean get() = http != null

    /** 最近一次启动失败的原因（中文）；启动成功后清空。 */
    @Volatile
    var lastError: String? = null
        private set

    private val forwarder: HttpClient by lazy {
        // 只转给本机：不走系统代理（公司代理常常连 127.0.0.1 也接管）
        HttpClient.newBuilder().proxy(HttpClient.Builder.NO_PROXY).connectTimeout(Duration.ofSeconds(3)).build()
    }

    /** 从 [preferredPort] 开始找可用端口，最多试 [attempts] 个，返回实际端口；都占用时抛 [IOException]（中文）。 */
    @Synchronized
    fun start(preferredPort: Int, attempts: Int = 10): Int {
        var last: IOException? = null
        for (candidate in preferredPort until preferredPort + attempts) {
            if (candidate !in 1..65535) break
            try {
                bind(candidate)
                return candidate
            } catch (e: IOException) {
                last = e
            }
        }
        val message = "端口 $preferredPort–${preferredPort + attempts - 1} 都被占用，EmmyLua 的 MCP 服务没有启动：${last?.message}"
        lastError = message
        throw IOException(message, last)
    }

    /**
     * 第二个 IDE 起来时只能落在后面的端口；默认端口那个 IDE 关掉后，项目配置里的地址就没人接了。
     * 定时调这个：默认端口空出来就搬过去（先绑新的再关旧的，搬不过去不影响现在的）。返回是否搬了。
     */
    @Synchronized
    fun moveTo(preferredPort: Int): Boolean {
        if (port == preferredPort || http == null) return false
        val old = http
        val oldPool = executor
        return try {
            bind(preferredPort)
            old?.stop(0)
            oldPool?.shutdownNow()
            true
        } catch (e: IOException) {
            false
        }
    }

    private fun bind(candidate: Int) {
        val s = HttpServer.create(InetSocketAddress(LOOPBACK, candidate), 64)
        val pool = newExecutor()
        s.executor = pool
        s.createContext("/") { exchange -> handle(exchange) }
        s.start()
        http = s
        executor = pool
        port = candidate
        lastError = null
    }

    @Synchronized
    fun stop() {
        http?.stop(0)
        http = null
        executor?.shutdownNow()
        executor = null
        port = -1
    }

    private fun newExecutor(): ExecutorService {
        // wait 会占住一个线程最多两分钟，所以要多线程；固定上限 + 排队，超过上限的请求等前面的返回，而不是被拒绝
        val counter = AtomicInteger()
        return ThreadPoolExecutor(32, 32, 60, TimeUnit.SECONDS, LinkedBlockingQueue()) { r ->
            Thread(r, "EmmyLua-MCP-${counter.incrementAndGet()}").apply { isDaemon = true }
        }.apply { allowCoreThreadTimeOut(true) }
    }

    private fun handle(exchange: HttpExchange) {
        try {
            if (!hostAllowed(exchange.requestHeaders.getFirst("Host"))) {
                send(exchange, 403, "text/plain", "Host 不是本机地址，已拒绝。")
                return
            }
            if (!originAllowed(exchange.requestHeaders.getFirst("Origin"))) {
                send(exchange, 403, "text/plain", "Origin 不是本机地址，已拒绝。")
                return
            }
            if (exchange.requestURI.path.trimEnd('/') != path) {
                send(exchange, 404, "text/plain", "没有这个地址：EmmyLua 的 MCP 服务在 $path。")
                return
            }
            when (exchange.requestMethod.uppercase()) {
                "POST" -> handlePost(exchange)
                "DELETE" -> {
                    exchange.requestHeaders.getFirst(SESSION_HEADER)?.let { server.endSession(it) }
                    send(exchange, 200, null, null)
                }
                // 不提供服务端主动推送的 SSE 流：规范允许 GET 返回 405
                "GET" -> {
                    exchange.responseHeaders.add("Allow", "POST, DELETE")
                    send(exchange, 405, "text/plain", "本服务不提供 SSE 推送流，请用 POST。")
                }
                "OPTIONS" -> {
                    exchange.responseHeaders.add("Allow", "POST, DELETE")
                    send(exchange, 204, null, null)
                }
                else -> send(exchange, 405, "text/plain", "Method not allowed")
            }
        } catch (e: Throwable) {
            runCatching { send(exchange, 500, "text/plain", "内部错误：${e.message}") }
        } finally {
            exchange.close()
        }
    }

    private fun handlePost(exchange: HttpExchange) {
        val length = exchange.requestHeaders.getFirst("Content-Length")?.toLongOrNull()
        if (length != null && length > MAX_BODY) {
            send(exchange, 413, "text/plain", "请求体过大")
            return
        }
        val bytes = exchange.requestBody.readNBytes(MAX_BODY + 1)
        if (bytes.size > MAX_BODY) {
            send(exchange, 413, "text/plain", "请求体过大")
            return
        }
        val session = exchange.requestHeaders.getFirst(SESSION_HEADER)
        val project = exchange.requestHeaders.getFirst(McpInstances.PROJECT_HEADER)?.trim()?.takeIf { it.isNotEmpty() }
        // 已经转过一次的不再转，免得两个 IDE 互相推
        val forwarded = exchange.requestHeaders.getFirst(FORWARDED_HEADER) != null
        if (project != null && !forwarded && !ownsProject(project)) {
            val peer = instances?.ownerOf(project)
            if (peer != null && peer != port && forward(exchange, peer, bytes, session, project)) return
        }
        val response = server.handlePost(String(bytes, Charsets.UTF_8), session, project)
        response.newSessionId?.let { exchange.responseHeaders.add(SESSION_HEADER, it) }
        send(exchange, response.status, if (response.body != null) "application/json; charset=utf-8" else null, response.body)
    }

    /** 原样转给开着这个项目的 IDE；那边连不上时返回 false，由这边自己答（工具会说项目没打开）。 */
    private fun forward(exchange: HttpExchange, peerPort: Int, body: ByteArray, session: String?, project: String): Boolean {
        val request = HttpRequest.newBuilder(URI("http://127.0.0.1:$peerPort$path"))
            .timeout(Duration.ofMinutes(5))
            .header("Content-Type", "application/json")
            .header("Accept", "application/json, text/event-stream")
            .header(McpInstances.PROJECT_HEADER, project)
            .header(FORWARDED_HEADER, "1")
            .apply { if (session != null) header(SESSION_HEADER, session) }
            .POST(HttpRequest.BodyPublishers.ofByteArray(body))
            .build()
        val response = try {
            forwarder.send(request, HttpResponse.BodyHandlers.ofByteArray())
        } catch (e: IOException) {
            return false
        } catch (e: InterruptedException) {
            Thread.currentThread().interrupt()
            return false
        }
        response.headers().firstValue(SESSION_HEADER).ifPresent { exchange.responseHeaders.add(SESSION_HEADER, it) }
        response.headers().firstValue("Content-Type").ifPresent { exchange.responseHeaders.set("Content-Type", it) }
        exchange.responseHeaders.set("Cache-Control", "no-store")
        val out = response.body()
        exchange.sendResponseHeaders(response.statusCode(), if (out.isEmpty()) -1 else out.size.toLong())
        if (out.isNotEmpty()) exchange.responseBody.use { it.write(out) }
        return true
    }

    private fun send(exchange: HttpExchange, status: Int, contentType: String?, body: String?) {
        val bytes = body?.toByteArray(Charsets.UTF_8)
        if (contentType != null) exchange.responseHeaders.set("Content-Type", contentType)
        exchange.responseHeaders.set("Cache-Control", "no-store")
        // 没有内容时长度 -1 表示没有响应体
        exchange.sendResponseHeaders(status, if (bytes == null || bytes.isEmpty()) -1 else bytes.size.toLong())
        if (bytes != null && bytes.isNotEmpty()) exchange.responseBody.use { it.write(bytes) }
    }

    companion object {
        const val PATH = "/mcp"
        /** 默认端口：写进项目配置的就是它。 */
        const val DEFAULT_PORT = 9330
        const val SESSION_HEADER = "Mcp-Session-Id"
        private const val FORWARDED_HEADER = "X-EmmyLua-Forwarded"
        private const val MAX_BODY = 4 * 1024 * 1024
        private val LOOPBACK: InetAddress = InetAddress.getByName("127.0.0.1")
        private val LOOPBACK_HOSTS = setOf("127.0.0.1", "localhost", "[::1]", "::1")

        fun url(port: Int = DEFAULT_PORT) = "http://127.0.0.1:$port$PATH"

        fun hostAllowed(host: String?): Boolean {
            if (host.isNullOrBlank()) return true // HTTP/1.0 客户端可能不带；只绑回环，外部连不进来
            val name = if (host.startsWith("[")) host.substringBefore(']') + "]" else host.substringBeforeLast(':', host)
            return name.lowercase() in LOOPBACK_HOSTS
        }

        fun originAllowed(origin: String?): Boolean {
            if (origin.isNullOrBlank()) return true // 非浏览器客户端不带 Origin
            if (origin == "null") return false
            val host = runCatching { URI(origin).host }.getOrNull() ?: return false
            return host.lowercase() in LOOPBACK_HOSTS
        }
    }
}
