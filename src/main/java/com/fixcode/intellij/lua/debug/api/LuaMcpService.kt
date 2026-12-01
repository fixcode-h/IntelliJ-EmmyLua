package com.fixcode.intellij.lua.debug.api

import com.intellij.openapi.Disposable
import com.intellij.openapi.extensions.ExtensionPointName
import com.intellij.openapi.project.Project
import java.nio.file.Path

/**
 * MCP 调试工具给 UI 用的门面：设置页、「MCP 服务没起来」提示、Agent 页都只认这个接口。
 * 由「MCP」实现并注册到 `com.fixcode.intellij.lua.debug.mcpService`。
 *
 * 工具由插件自己的 MCP 服务提供（`http://127.0.0.1:9330/mcp`，2026-12-01 起不再挂在 IDE 自带的 MCP 服务器上）；
 * 这里报告它的状态，并且「安装 MCP 到项目」：把它的地址写进项目里各 Agent 的配置文件。端口和是否允许任意 Lua 存在
 * [com.fixcode.intellij.lua.debug.ui.settings.LuaDebugSettings]。
 */
interface LuaMcpService {
    /** 插件 MCP 服务的状态。读的是内存里的状态，可以在 EDT 上调。 */
    fun serverState(): LuaMcpServerState

    /** 打开「设置 → 工具 → EmmyLua 调试」（端口），关掉后服务没在跑就再起一次。 */
    fun openServerSettings(project: Project?)

    /** 服务提供的工具名。 */
    fun toolNames(): List<String>

    /**
     * 可以安装到的根目录，第一个是推荐的：版本管理根（没有版本管理的 UE 项目用含 .uproject 的目录），
     * 然后是 IDE 识别的其他 VCS 根，最后是项目目录。读 VCS 配置，很快，可以在 EDT 上调。
     */
    fun installRoots(project: Project): List<Path>

    /** 每个支持的客户端在 [root] 下的安装状态。读文件，可能阻塞，UI 在后台调用。 */
    fun installStatus(project: Project, root: Path): List<LuaMcpClientStatus>

    /**
     * 写入/更新配置（合并不覆盖，写的是插件 MCP 服务的地址，顺手删掉以前装的 IDE 自带 MCP 服务器那一项）。返回每个客户端的结果；失败项带要手动粘贴的片段。
     * 阻塞，UI 在后台调用，写完后 UI 负责刷新 VFS 和提示加入版本管理。
     */
    fun install(project: Project, root: Path, clients: Collection<LuaMcpClient>): List<LuaMcpInstallResult>

    fun uninstall(project: Project, root: Path, clients: Collection<LuaMcpClient>): List<LuaMcpInstallResult>

    /** 有 Agent 调用、授权变化时通知（任意线程，UI 自己切 EDT）。 */
    fun addListener(listener: () -> Unit, parent: Disposable)

    /** 最近的 Agent 调用（新的在后），给调试窗口「Agent」页用。 */
    fun recentCalls(limit: Int = 200): List<LuaMcpCallRecord>

    /** 「撤销 Agent 控制」：收回本 IDE 所有会话已授予的控制权，之后再控制要重新确认。 */
    fun revokeAgentControl()

    /** 「清除 Agent 断点」：删掉 origin = agent 的断点。 */
    fun clearAgentBreakpoints(project: Project)

    companion object {
        val EP: ExtensionPointName<LuaMcpService> =
            ExtensionPointName.create("com.fixcode.intellij.lua.debug.mcpService")

        fun getInstance(): LuaMcpService? = EP.extensionList.firstOrNull()
    }
}

data class LuaMcpServerState(
    /** 这个插件包里有 MCP 工具（总是 true，留着给 UI 判断）。 */
    val available: Boolean,
    /** 服务在跑。 */
    val running: Boolean,
    /** 写进客户端配置的地址（设置里的端口）。 */
    val url: String? = null,
    /** 设置里的端口被另一个 IDE 占着、这个 IDE 落在别的端口时的实际地址；请求打到默认端口那个 IDE 后按项目转过来。 */
    val actualUrl: String? = null,
    /** 最近 10 分钟调用过工具的客户端数。 */
    val activeClients: Int = 0,
    /** 写进客户端配置的条目名（`emmylua`）。 */
    val serverName: String? = null,
    /** 没起来的原因（端口都被占）。 */
    val error: String? = null,
)

/** 支持写入配置的 MCP 客户端。 */
enum class LuaMcpClient(val displayName: String, val projectLevel: Boolean) {
    CLAUDE_CODE("Claude Code", true),
    CURSOR("Cursor", true),
    VSCODE("VS Code / Copilot", true),
    GEMINI("Gemini CLI", true),
    /** 写用户级 ~/.codex/config.toml，UI 要单独提示"这是全局配置"。 */
    CODEX("Codex", false),
}

data class LuaMcpClientStatus(
    val client: LuaMcpClient,
    val configFile: Path,
    /** 对应目录已存在（例如有 .cursor/），安装对话框默认勾选。 */
    val detected: Boolean,
    /** 配置里有我们这一项。 */
    val installed: Boolean,
    /** 已安装但地址不一致，或者还留着旧条目（旧版的 emmylua-debug、IDE 自带 MCP 服务器那一项），需要更新。 */
    val outdated: Boolean = false,
    /** 还有旧条目：旧版的 emmylua-debug，或以前装的 IDE 自带 MCP 服务器那一项。 */
    val legacy: Boolean = false,
    /** 文件解析失败等。 */
    val error: String? = null,
)

data class LuaMcpInstallResult(
    val client: LuaMcpClient,
    val configFile: Path,
    val success: Boolean,
    /** 失败原因（中文）。 */
    val message: String? = null,
    /** 失败时让用户手动粘贴的配置片段。 */
    val manualSnippet: String? = null,
    /** 这次是新建的文件（UI 据此提示是否加入版本管理）。 */
    val created: Boolean = false,
)

data class LuaMcpCallRecord(
    val timestampMillis: Long,
    val tool: String,
    val argsSummary: String,
    val resultSummary: String,
    val success: Boolean,
    /** 发起调用的客户端名（initialize 时的 clientInfo.name，拿不到时为空）。 */
    val clientName: String? = null,
    val sessionId: String? = null,
)
