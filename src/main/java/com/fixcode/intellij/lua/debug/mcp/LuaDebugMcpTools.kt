package com.fixcode.intellij.lua.debug.mcp

import com.intellij.openapi.Disposable
import com.intellij.openapi.application.ApplicationInfo
import com.intellij.openapi.application.ReadAction
import com.intellij.openapi.components.Service
import com.intellij.openapi.components.service
import com.intellij.openapi.diagnostic.Logger
import com.intellij.openapi.project.ProjectManager
import com.intellij.openapi.roots.ProjectRootManager
import com.intellij.openapi.vfs.VfsUtilCore
import com.fixcode.intellij.lua.debugger.mcp.CompositeLuaDebugBackend
import com.fixcode.intellij.lua.debugger.mcp.EmmyLuaDebugMcp
import com.fixcode.intellij.lua.debugger.mcp.LuaDebugBackend
import com.fixcode.intellij.lua.debugger.mcp.code.LuaCodeBackend
import com.fixcode.intellij.lua.lsp.EmmyLuaCodeBackend
import com.intellij.openapi.project.Project
import java.util.concurrent.ConcurrentHashMap
import com.fixcode.intellij.lua.debugger.mcp.protocol.McpLogger
import java.nio.file.Path
import java.util.concurrent.CopyOnWriteArrayList
import com.fixcode.intellij.lua.debug.ui.settings.LuaDebugSettings
import com.fixcode.intellij.lua.debugger.mcp.http.McpHttpHost
import com.fixcode.intellij.lua.debugger.mcp.http.McpInstances
import com.fixcode.intellij.lua.debugger.mcp.http.McpPluginFile
import com.fixcode.intellij.lua.debugger.mcp.protocol.McpServer
import com.intellij.ide.plugins.PluginManagerCore
import com.intellij.openapi.extensions.PluginId
import com.intellij.util.concurrency.AppExecutorUtil
import java.io.IOException
import java.util.concurrent.ScheduledFuture
import java.util.concurrent.TimeUnit

/**
 * 应用级：Lua 调试工具的唯一一份状态（授权、调用记录、各客户端看过的暂停），以及插件自己的 MCP 服务
 * （`http://127.0.0.1:9330/mcp`，[McpHttpHost]）。2026-12-01 起不再注册到 IDE 自带的 MCP 服务器（用户定）。
 * 多个打开的项目合成一个引擎（[CompositeLuaDebugBackend]）。
 * 代码查找工具 `lua_code` 也挂在这里：每个打开的项目一个 [EmmyLuaCodeBackend]，焦点项目排第一。
 *
 * 开着几个 IDE 时：第一个占默认端口，后面的落在下一个端口，互相在 `~/.emmylua/mcp-instances` 登记开着的项目；
 * 请求带的项目不在这个 IDE 里就转给开着它的那个（[McpInstances]）。默认端口空出来时搬过去（[watchPort]）。
 * 服务起来时另写一份 `~/.emmylua/mcp-plugin.json`（[McpPluginFile]），退出不删，别的程序据此知道装过这个插件。
 */
@Service(Service.Level.APP)
class LuaDebugMcpTools : Disposable {
    private val log = Logger.getInstance(LuaDebugMcpTools::class.java)
    private val listeners = CopyOnWriteArrayList<() -> Unit>()

    val mcp: EmmyLuaDebugMcp = EmmyLuaDebugMcp(
        backend = ::compositeBackend,
        confirmer = IdeMcpConfirmer(),
        logger = McpLogger { level, event, message, fields, error ->
            val line = buildString {
                append(event)
                fields.forEach { (k, v) -> if (v != null) append(' ').append(k).append('=').append(v) }
                if (message != null) append(" · ").append(message)
            }
            when (level) {
                McpLogger.Level.DEBUG -> log.debug(line)
                McpLogger.Level.INFO -> log.info(line)
                McpLogger.Level.WARN -> log.warn(line)
                // 内部错误带堆栈，但用 warn 级别：error 级别会在 IDE 里弹红色异常提示，打扰用户
                McpLogger.Level.ERROR -> log.warn(line, error)
            }
        },
        code = ::codeBackends,
    )

    /** 按项目复用：后端里缓存了语言服务器和库目录。 */
    private val codeBackendCache = ConcurrentHashMap<Project, EmmyLuaCodeBackend>()

    private fun codeBackends(): List<LuaCodeBackend> {
        codeBackendCache.keys.removeIf { it.isDisposed }
        val focused = focusedProjectName()
        return ProjectManager.getInstance().openProjects
            .filter { !it.isDisposed && !it.isDefault }
            .sortedByDescending { it.name == focused }
            .map { project -> codeBackendCache.computeIfAbsent(project) { EmmyLuaCodeBackend(it) } }
    }

    private val instances = McpInstances(Path.of(System.getProperty("user.home"), ".emmylua", "mcp-instances"))

    private val pluginFile = McpPluginFile(Path.of(System.getProperty("user.home"), ".emmylua", "mcp-plugin.json"))

    val server = McpServer("emmylua", pluginVersion(), mcp.dispatcher, EmmyLuaDebugMcp.INSTRUCTIONS)

    val host = McpHttpHost(server, ownsProject = ::ownsProject, instances = instances)

    @Volatile
    private var portWatch: ScheduledFuture<*>? = null

    init {
        // 调用、授权变化都通知 UI（Agent 页）
        mcp.dispatcher.addListener(::fireChanged)
        mcp.policy.addListener(::fireChanged)
    }

    /** 想用的端口（设置里改；默认 9330，写进项目配置的就是它）。 */
    fun preferredPort(): Int = LuaDebugSettings.getInstance().mcpPort

    /** 起服务（已经在跑就只更新登记）。项目打开、关闭、改端口时调。失败记日志，状态里带原因。 */
    @Synchronized
    fun ensureStarted() {
        if (!host.isRunning) {
            try {
                val port = host.start(preferredPort())
                log.info("mcp.server.started url=${McpHttpHost.url(port)}")
                writePluginFile()
            } catch (e: IOException) {
                log.warn("mcp.server.failed ${e.message}")
            }
            fireChanged()
        }
        publish()
        watchPort()
    }

    /** 留一份「装过」给别的程序看（[McpPluginFile]）；写不进去只记日志，服务照常。 */
    private fun writePluginFile() {
        pluginFile.write(pluginVersion(), preferredPort(), ApplicationInfo.getInstance().fullApplicationName)
            .onFailure { log.warn("mcp.plugin_file.failed $it") }
    }

    /** 改了端口：在新端口上重起。 */
    @Synchronized
    fun restart() {
        host.stop()
        ensureStarted()
    }

    /** 把这个 IDE 开着的项目写进登记，别的 IDE 收到这些项目的请求会转过来。 */
    fun publish() {
        if (!host.isRunning) return instances.remove()
        instances.publish(host.port, openProjects().mapNotNull { it.basePath })
    }

    /** 落在后面的端口时每分钟看一次默认端口空没空，空了就搬过去（项目配置里写的是默认端口）。 */
    private fun watchPort() {
        if (portWatch != null) return
        portWatch = AppExecutorUtil.getAppScheduledExecutorService().scheduleWithFixedDelay({
            runCatching {
                if (host.isRunning && host.port != preferredPort() && host.moveTo(preferredPort())) {
                    log.info("mcp.server.moved url=${McpHttpHost.url(host.port)}")
                    publish()
                    fireChanged()
                }
            }
        }, 60, 60, TimeUnit.SECONDS)
    }

    /** 请求头里的项目目录是不是这个 IDE 开着的某个项目（同一目录、里面或上级）。 */
    private fun ownsProject(path: String): Boolean {
        val target = runCatching { Path.of(path).toAbsolutePath().normalize() }.getOrNull() ?: return false
        return openProjects().any { project ->
            val roots = listOfNotNull(project.basePath) + runCatching {
                ReadAction.compute<List<String>, RuntimeException> { ProjectRootManager.getInstance(project).contentRoots.map { it.path } }
            }.getOrDefault(emptyList())
            roots.any { r -> runCatching { McpInstances.matchScore(target, Path.of(r).toAbsolutePath().normalize()) != null }.getOrDefault(false) }
        }
    }

    private fun openProjects() = ProjectManager.getInstance().openProjects.filter { !it.isDisposed && !it.isDefault }

    private fun pluginVersion(): String =
        PluginManagerCore.getPlugin(PluginId.getId(PLUGIN_ID))?.version ?: "dev"

    fun addListener(listener: () -> Unit): AutoCloseable {
        listeners += listener
        return AutoCloseable { listeners.remove(listener) }
    }

    fun fireChanged() = listeners.forEach { runCatching { it() } }

    private fun compositeBackend(): LuaDebugBackend? {
        if (LuaMcpBackendProvider.EP.extensionList.isEmpty()) return null
        return CompositeLuaDebugBackend {
            ProjectManager.getInstance().openProjects
                .filter { !it.isDisposed && !it.isDefault }
                .mapNotNull { project ->
                    val backend = LuaMcpBackendProvider.backendFor(project) ?: return@mapNotNull null
                    val roots = buildList {
                        project.basePath?.let { add(Path.of(it)) }
                        runCatching {
                            ReadAction.compute<List<Path>, RuntimeException> {
                                ProjectRootManager.getInstance(project).contentRoots.map { VfsUtilCore.virtualToIoFile(it).toPath() }
                            }
                        }.getOrNull()?.let { addAll(it) }
                    }
                    CompositeLuaDebugBackend.Member(project.name, roots.map { it.toAbsolutePath().normalize() }.distinct(), backend)
                }
                .sortedByDescending { it.name == focusedProjectName() }
        }
    }

    private fun focusedProjectName(): String? =
        com.intellij.openapi.wm.IdeFocusManager.getGlobalInstance().lastFocusedFrame?.project?.name

    override fun dispose() {
        portWatch?.cancel(false)
        host.stop()
        instances.remove()
        listeners.clear()
        codeBackendCache.clear()
    }

    companion object {
        private const val PLUGIN_ID = "com.fixcode.emmylua.enhanced"

        fun getInstance(): LuaDebugMcpTools = service()
    }
}
