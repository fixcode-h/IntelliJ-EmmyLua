package com.fixcode.intellij.lua.debugger.mcp.protocol

import com.fixcode.intellij.lua.debugger.mcp.json.Json
import java.util.UUID
import java.util.concurrent.ConcurrentHashMap

/**
 * MCP 的 JSON-RPC 部分，和传输无关：HTTP 宿主（[com.fixcode.intellij.lua.debugger.mcp.http.McpHttpHost]）把请求体、
 * `Mcp-Session-Id` 和项目头交进来，拿回状态码和响应体。工具调用全部转给 [dispatcher]（参数校验、错误格式、日志、调用记录只有那一份）。
 *
 * 插件自己开服务、不再挂在 IDE 自带的 MCP 服务器上（用户 2026-12-01 定）：IDE 的服务器每个版本接口都在变、
 * 要先定项目、默认只能经路由器转调、不转发 `_meta`，Agent 和面板都得为它绕一层。
 *
 * 只实现需要的子集：initialize / ping / tools/list / tools/call（+ 空的 resources、prompts）。不做服务端主动推送（SSE）：
 * `wait` 是阻塞的请求-响应，所有客户端都支持。
 */
class McpServer(
    private val serverName: String,
    private val serverVersion: String,
    private val dispatcher: McpToolDispatcher,
    private val instructions: String? = null,
) {
    /** 协议会话（initialize 分配）→ 客户端信息；调用时按会话 id 取 dispatcher 里的客户端状态。 */
    private class Session(val id: String, val clientName: String?, val clientVersion: String?) {
        @Volatile
        var lastActiveMillis: Long = System.currentTimeMillis()
    }

    private val sessions = ConcurrentHashMap<String, Session>()

    class Response(
        val status: Int,
        val body: String?,
        /** initialize 成功时新分配的会话 id，宿主放进 Mcp-Session-Id 响应头。 */
        val newSessionId: String? = null,
    )

    /**
     * [projectPath]：请求头里写的项目目录（安装到项目时写进配置），Agent 调用没带 `projectPath` 参数时补上，
     * `lua_code` 按它选项目。
     */
    fun handlePost(body: String, sessionIdHeader: String?, projectPath: String? = null): Response {
        val message = try {
            Json.parse(body)
        } catch (e: Exception) {
            return Response(400, rpcError(null, PARSE_ERROR, "请求体不是合法 JSON：${e.message}"))
        }
        if (message is List<*>) {
            // 2025-06-18 起 MCP 不再支持批量请求
            return Response(400, rpcError(null, INVALID_REQUEST, "不支持 JSON-RPC 批量请求"))
        }
        @Suppress("UNCHECKED_CAST")
        val obj = message as? Map<String, Any?>
            ?: return Response(400, rpcError(null, INVALID_REQUEST, "请求必须是 JSON 对象"))
        val id = obj["id"]
        val method = obj["method"] as? String
            // 客户端发来的 response（我们不发请求），忽略
            ?: return Response(202, null)

        if (method == "initialize") {
            if (id == null) return Response(400, rpcError(null, INVALID_REQUEST, "initialize 必须带 id"))
            return initialize(id, obj["params"] as? Map<*, *>)
        }

        // 没带会话头（curl、简易客户端、IDE 重启后客户端还拿着旧 id）都当匿名会话处理，不报 404：
        // 客户端重新握手要靠用户重开对话，报错只会让 Agent 以为工具坏了
        val session = sessionIdHeader?.takeIf { it.isNotBlank() }?.let { sessions[it] }
        session?.lastActiveMillis = System.currentTimeMillis()

        // 通知：notifications/initialized、notifications/cancelled 等，不需要回包
        if (id == null) return Response(202, null)

        @Suppress("UNCHECKED_CAST")
        val params = obj["params"] as? Map<String, Any?> ?: emptyMap()
        return when (method) {
            "ping" -> Response(200, rpcResult(id, emptyMap<String, Any?>()))
            "tools/list" -> Response(200, rpcResult(id, mapOf("tools" to dispatcher.tools.map { it.descriptor() })))
            "tools/call" -> Response(200, callTool(id, params, session, projectPath))
            "resources/list" -> Response(200, rpcResult(id, mapOf("resources" to emptyList<Any>())))
            "resources/templates/list" -> Response(200, rpcResult(id, mapOf("resourceTemplates" to emptyList<Any>())))
            "prompts/list" -> Response(200, rpcResult(id, mapOf("prompts" to emptyList<Any>())))
            else -> Response(200, rpcError(id, METHOD_NOT_FOUND, "不支持的方法 $method"))
        }
    }

    /** 客户端 DELETE 会话。 */
    fun endSession(sessionId: String): Boolean = sessions.remove(sessionId) != null

    private fun initialize(id: Any, params: Map<*, *>?): Response {
        val requested = params?.get("protocolVersion") as? String
        val version = if (requested != null && requested in SUPPORTED_PROTOCOLS) requested else LATEST_PROTOCOL
        val clientInfo = params?.get("clientInfo") as? Map<*, *>
        val session = Session(UUID.randomUUID().toString(), clientInfo?.get("name") as? String, clientInfo?.get("version") as? String)
        sessions[session.id] = session
        pruneSessions()
        val result = linkedMapOf<String, Any?>(
            "protocolVersion" to version,
            "capabilities" to linkedMapOf(
                "tools" to linkedMapOf("listChanged" to false),
                "resources" to linkedMapOf("listChanged" to false),
                "prompts" to linkedMapOf("listChanged" to false),
            ),
            "serverInfo" to linkedMapOf("name" to serverName, "title" to "EmmyLua", "version" to serverVersion),
        )
        if (instructions != null) result["instructions"] = instructions
        return Response(200, rpcResult(id, result), newSessionId = session.id)
    }

    /** 结果统一是一个 text 内容块（紧凑 JSON），出错时 `isError: true`；格式、日志、调用记录都在 [McpToolDispatcher.call]。 */
    private fun callTool(id: Any, params: Map<String, Any?>, session: Session?, projectPath: String?): String {
        val name = params["name"] as? String ?: return rpcError(id, INVALID_PARAMS, "缺少工具名 name")
        @Suppress("UNCHECKED_CAST")
        val raw = params["arguments"] as? Map<String, Any?> ?: emptyMap()
        val args = if (projectPath.isNullOrBlank() || raw[McpTool.PROJECT_PATH] != null) raw else raw + (McpTool.PROJECT_PATH to projectPath)
        val client = dispatcher.client(session?.id, session?.clientName, session?.clientVersion)
        val result = dispatcher.call(name, args, client)
        val out = linkedMapOf<String, Any?>("content" to listOf(linkedMapOf("type" to "text", "text" to result.text)))
        if (result.isError) out["isError"] = true
        return rpcResult(id, out)
    }

    private fun pruneSessions() {
        // 客户端常常不发 DELETE；只保留最近的若干个
        if (sessions.size <= MAX_SESSIONS) return
        sessions.values.sortedBy { it.lastActiveMillis }.take(sessions.size - MAX_SESSIONS).forEach { sessions.remove(it.id) }
    }

    companion object {
        const val LATEST_PROTOCOL = "2025-06-18"
        val SUPPORTED_PROTOCOLS = setOf("2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05")
        private const val MAX_SESSIONS = 64

        const val PARSE_ERROR = -32700
        const val INVALID_REQUEST = -32600
        const val METHOD_NOT_FOUND = -32601
        const val INVALID_PARAMS = -32602

        fun rpcResult(id: Any?, result: Any?): String = Json.write(linkedMapOf("jsonrpc" to "2.0", "id" to id, "result" to result))

        fun rpcError(id: Any?, code: Int, message: String): String =
            Json.write(linkedMapOf("jsonrpc" to "2.0", "id" to id, "error" to linkedMapOf("code" to code, "message" to message)))
    }
}
