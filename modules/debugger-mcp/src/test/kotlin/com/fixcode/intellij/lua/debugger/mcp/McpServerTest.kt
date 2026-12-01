package com.fixcode.intellij.lua.debugger.mcp

import com.fixcode.intellij.lua.debugger.mcp.http.McpHttpHost
import com.fixcode.intellij.lua.debugger.mcp.http.McpInstances
import com.fixcode.intellij.lua.debugger.mcp.json.Json
import com.fixcode.intellij.lua.debugger.mcp.protocol.McpCallLog
import com.fixcode.intellij.lua.debugger.mcp.protocol.McpServer
import com.fixcode.intellij.lua.debugger.mcp.protocol.McpTool
import com.fixcode.intellij.lua.debugger.mcp.protocol.McpToolDispatcher
import com.fixcode.intellij.lua.debugger.mcp.protocol.PermissionLevel
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.net.URI
import java.net.http.HttpClient
import java.net.http.HttpRequest
import java.net.http.HttpResponse
import java.nio.file.Files

/** 插件自己的 MCP 服务：JSON-RPC 子集、项目头补 projectPath、HTTP 安全检查、多个 IDE 时按项目转发。 */
class McpServerTest {
    private val hosts = ArrayList<McpHttpHost>()
    private val http = HttpClient.newBuilder().proxy(HttpClient.Builder.NO_PROXY).build()

    @After
    fun tearDown() = hosts.forEach { it.stop() }

    /** 一个回显工具：返回收到的参数和这个服务的名字，看得出请求落在哪个 IDE。 */
    private fun server(name: String): McpServer {
        val echo = McpTool("echo", "Echo", "回显", "Echo.", mapOf("type" to "object", "properties" to mapOf("x" to mapOf("type" to "string"))), PermissionLevel.READ) { call ->
            linkedMapOf("server" to name, "x" to call.args.string("x"), "projectPath" to call.args.string(McpTool.PROJECT_PATH))
        }
        return McpServer("emmylua", "1.0", McpToolDispatcher(listOf(echo), McpCallLog()), instructions = "hi")
    }

    private fun start(server: McpServer, owns: (String) -> Boolean = { true }, instances: McpInstances? = null, port: Int = 0): McpHttpHost {
        val host = McpHttpHost(server, owns, instances)
        host.start(if (port == 0) freePort() else port, 1)
        hosts += host
        return host
    }

    private fun freePort() = java.net.ServerSocket(0).use { it.localPort }

    private fun post(port: Int, body: Map<String, Any?>, headers: Map<String, String> = emptyMap()): HttpResponse<String> {
        val b = HttpRequest.newBuilder(URI("http://127.0.0.1:$port/mcp")).POST(HttpRequest.BodyPublishers.ofString(Json.write(body)))
            .header("Content-Type", "application/json")
        headers.forEach { (k, v) -> b.header(k, v) }
        return http.send(b.build(), HttpResponse.BodyHandlers.ofString())
    }

    @Suppress("UNCHECKED_CAST")
    private fun result(r: HttpResponse<String>) = Json.parseObject(r.body())["result"] as Map<String, Any?>

    @Suppress("UNCHECKED_CAST")
    private fun callText(r: HttpResponse<String>): Map<String, Any?> {
        val content = result(r)["content"] as List<Map<String, Any?>>
        return Json.parseObject(content[0]["text"] as String)
    }

    private fun call(x: String) = mapOf("jsonrpc" to "2.0", "id" to 2, "method" to "tools/call", "params" to mapOf("name" to "echo", "arguments" to mapOf("x" to x)))

    @Test
    fun `initialize 分配会话，tools-list 带中文名，tools-call 走分发器`() {
        val host = start(server("a"))
        val init = post(host.port, mapOf("jsonrpc" to "2.0", "id" to 1, "method" to "initialize", "params" to mapOf("protocolVersion" to "2025-03-26", "clientInfo" to mapOf("name" to "agent-panel"))))
        assertEquals(200, init.statusCode())
        val sid = init.headers().firstValue(McpHttpHost.SESSION_HEADER).orElse(null)
        assertNotNull(sid)
        assertEquals("2025-03-26", result(init)["protocolVersion"])
        assertEquals("hi", result(init)["instructions"])
        val list = post(host.port, mapOf("jsonrpc" to "2.0", "id" to 2, "method" to "tools/list"), mapOf(McpHttpHost.SESSION_HEADER to sid))
        @Suppress("UNCHECKED_CAST")
        val tool = (result(list)["tools"] as List<Map<String, Any?>>).single()
        assertEquals("echo", tool["name"])
        @Suppress("UNCHECKED_CAST")
        assertEquals("回显", ((tool["_meta"] as Map<String, Any?>)["titles"] as Map<String, Any?>)["zh"])
        assertEquals("1", callText(post(host.port, call("1"), mapOf(McpHttpHost.SESSION_HEADER to sid)))["x"])
        // 通知不回包
        assertEquals(202, post(host.port, mapOf("jsonrpc" to "2.0", "method" to "notifications/initialized")).statusCode())
        // IDE 重启后客户端拿着旧会话 id：照样能调，不报 404
        assertEquals("2", callText(post(host.port, call("2"), mapOf(McpHttpHost.SESSION_HEADER to "stale")))["x"])
    }

    @Test
    fun `项目头补成 projectPath，Agent 自己传的优先`() {
        val host = start(server("a"))
        val r = callText(post(host.port, call("1"), mapOf(McpInstances.PROJECT_HEADER to "/work/Game")))
        assertEquals("/work/Game", r["projectPath"])
        val own = mapOf("jsonrpc" to "2.0", "id" to 3, "method" to "tools/call", "params" to mapOf("name" to "echo", "arguments" to mapOf("projectPath" to "/other")))
        assertEquals("/other", callText(post(host.port, own, mapOf(McpInstances.PROJECT_HEADER to "/work/Game")))["projectPath"])
    }

    @Test
    fun `未知工具和坏请求`() {
        val host = start(server("a"))
        val unknown = post(host.port, mapOf("jsonrpc" to "2.0", "id" to 1, "method" to "tools/call", "params" to mapOf("name" to "nope")))
        assertEquals(true, result(unknown)["isError"])
        val bad = http.send(HttpRequest.newBuilder(URI("http://127.0.0.1:${host.port}/mcp")).POST(HttpRequest.BodyPublishers.ofString("{")).build(), HttpResponse.BodyHandlers.ofString())
        assertEquals(400, bad.statusCode())
        val get = http.send(HttpRequest.newBuilder(URI("http://127.0.0.1:${host.port}/mcp")).GET().build(), HttpResponse.BodyHandlers.ofString())
        assertEquals(405, get.statusCode())
        val origin = post(host.port, call("1"), mapOf("Origin" to "https://evil.example"))
        assertEquals(403, origin.statusCode())
    }

    @Test
    fun `项目不在这个 IDE 时转给开着它的 IDE，会话头一起带过去`() {
        val dir = Files.createTempDirectory("emmy-instances")
        try {
            val b = start(server("b"), owns = { it.startsWith("/work/Tools") })
            McpInstances(dir, pid = 1_000_001).publish(b.port, listOf("/work/Tools"))
            val a = start(server("a"), owns = { it.startsWith("/work/Game") }, instances = McpInstances(dir, alive = { true }))
            val viaA = callText(post(a.port, call("1"), mapOf(McpInstances.PROJECT_HEADER to "/work/Tools")))
            assertEquals("这个项目开在另一个 IDE：转过去", "b", viaA["server"])
            assertEquals("/work/Tools", viaA["projectPath"])
            assertEquals("a", callText(post(a.port, call("1"), mapOf(McpInstances.PROJECT_HEADER to "/work/Game")))["server"])
            assertEquals("没人开着的项目由自己答", "a", callText(post(a.port, call("1"), mapOf(McpInstances.PROJECT_HEADER to "/work/Else")))["server"])
        } finally {
            dir.toFile().deleteRecursively()
        }
    }

    @Test
    fun `登记：死掉的进程删掉，按最贴近的目录选`() {
        val dir = Files.createTempDirectory("emmy-instances")
        try {
            McpInstances(dir, pid = 101).publish(9331, listOf("/p4/Game"))
            McpInstances(dir, pid = 102).publish(9332, listOf("/p4/Game/Sub"))
            McpInstances(dir, pid = 103).publish(9333, listOf("/x"))
            val me = McpInstances(dir, pid = 100, alive = { it != 103L })
            assertEquals(9332, me.ownerOf("/p4/Game/Sub/Content"))
            assertEquals(9331, me.ownerOf("/p4/Game"))
            assertEquals("给的是上级目录（P4 根）也认", 9331, me.ownerOf("/p4"))
            assertNull(me.ownerOf("/x"))
            assertFalse("死掉的登记被删掉", Files.exists(dir.resolve("103.json")))
            assertTrue(Files.exists(dir.resolve("101.json")))
        } finally {
            dir.toFile().deleteRecursively()
        }
    }

    @Test
    fun `默认端口空出来时搬过去`() {
        val taken = java.net.ServerSocket(0, 1, java.net.InetAddress.getByName("127.0.0.1"))
        val preferred = taken.localPort
        val host = McpHttpHost(server("a")).also { hosts += it }
        val actual = host.start(preferred, 5)
        assertTrue(actual != preferred)
        assertFalse(host.moveTo(preferred))
        taken.close()
        assertTrue(host.moveTo(preferred))
        assertEquals(preferred, host.port)
        assertEquals("a", callText(post(preferred, call("1")))["server"])
    }

}
