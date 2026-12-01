package com.fixcode.intellij.lua.debug.mcp

import com.intellij.openapi.Disposable
import com.intellij.openapi.application.ReadAction
import com.intellij.openapi.diagnostic.Logger
import com.intellij.openapi.options.ShowSettingsUtil
import com.intellij.openapi.project.Project
import com.intellij.openapi.util.Disposer
import com.intellij.openapi.vcs.ProjectLevelVcsManager
import com.intellij.openapi.vfs.VfsUtilCore
import com.fixcode.intellij.lua.debug.api.LuaMcpCallRecord
import com.fixcode.intellij.lua.debug.api.LuaMcpClient
import com.fixcode.intellij.lua.debug.api.LuaMcpClientStatus
import com.fixcode.intellij.lua.debug.api.LuaMcpInstallResult
import com.fixcode.intellij.lua.debug.api.LuaMcpServerState
import com.fixcode.intellij.lua.debug.api.LuaMcpService
import com.fixcode.intellij.lua.debugger.mcp.BreakpointFilter
import com.fixcode.intellij.lua.debugger.mcp.install.McpClientKind
import com.fixcode.intellij.lua.debugger.mcp.install.McpInstallOutcome
import com.fixcode.intellij.lua.debugger.mcp.install.McpInstaller
import com.fixcode.intellij.lua.debugger.mcp.install.McpServerEndpoint
import com.fixcode.intellij.lua.debugger.mcp.http.McpHttpHost
import com.fixcode.intellij.lua.debugger.mcp.install.VcsRoot
import java.nio.file.Files
import java.nio.file.Path
import java.util.concurrent.TimeUnit

/**
 * [LuaMcpService] 的实现：UI（设置页、提示、安装弹窗、Agent 页）只认这个接口。
 * 状态都在应用级的 [LuaDebugMcpTools] 里，这个类本身无状态，由扩展点创建。
 */
class LuaMcpServiceImpl : LuaMcpService {
    private val log = Logger.getInstance(LuaMcpServiceImpl::class.java)
    private val installer = McpInstaller()

    private val tools: LuaDebugMcpTools get() = LuaDebugMcpTools.getInstance()

    override fun serverState(): LuaMcpServerState {
        val host = tools.host
        // 项目打开时的提示可能比起服务的启动活动先跑：还没起过（也没失败过）就先起
        if (!host.isRunning && host.lastError == null) tools.ensureStarted()
        return LuaMcpServerState(
            available = true,
            running = host.isRunning,
            // 写进配置的是想用的端口（全组共用）；正在用别的端口（默认端口被另一个 IDE 占着）时另外报出来
            url = McpHttpHost.url(tools.preferredPort()),
            actualUrl = if (host.isRunning && host.port != tools.preferredPort()) McpHttpHost.url(host.port) else null,
            activeClients = tools.mcp.dispatcher.activeClientCount(),
            serverName = McpInstaller.SERVER_NAME,
            error = host.lastError,
        )
    }

    override fun openServerSettings(project: Project?) {
        ShowSettingsUtil.getInstance().showSettingsDialog(project, SETTINGS_ID)
        // 设置里可能改了端口，或者占端口的程序关了：回来后再起一次
        tools.ensureStarted()
    }

    override fun toolNames(): List<String> = tools.mcp.dispatcher.toolNames

    override fun addListener(listener: () -> Unit, parent: Disposable) {
        val sub = tools.addListener(listener)
        Disposer.register(parent) { sub.close() }
    }

    /**
     * 安装位置，第一个是推荐的：[VcsRoot.installRoot] 算出来的根（版本管理根；没有版本管理的 UE 项目用含 .uproject 的目录），
     * 然后是 IDE 已识别的、包含项目目录的 VCS 根（IDE 配了 VCS 映射但目录里没有标记文件时），最后是项目里的其他 VCS 根（多仓库项目）。
     */
    override fun installRoots(project: Project): List<Path> {
        val base = project.basePath?.let { Path.of(it).toAbsolutePath().normalize() }
        val vcsRoots = runCatching {
            ReadAction.compute<List<Path>, RuntimeException> {
                ProjectLevelVcsManager.getInstance(project).allVersionedRoots.map { VfsUtilCore.virtualToIoFile(it).toPath().toAbsolutePath().normalize() }
            }
        }.getOrDefault(emptyList())
        val roots = LinkedHashSet<Path>()
        if (base != null) {
            roots.add(VcsRoot.installRoot(base) { p4ClientRoot(base) })
            vcsRoots.filter { base.startsWith(it) }.sortedBy { it.nameCount }.forEach { roots.add(it) }
        }
        vcsRoots.filter { base == null || !base.startsWith(it) }.forEach { roots.add(it) }
        if (base != null) roots.add(base)
        return roots.toList()
    }

    /** 写进配置的地址，带上本项目目录（请求头 X-EmmyLua-Project）：服务按它选项目、转给开着这个项目的 IDE。 */
    private fun endpoint(project: Project) = McpServerEndpoint(McpHttpHost.url(tools.preferredPort()), projectPath = project.basePath)

    override fun installStatus(project: Project, root: Path): List<LuaMcpClientStatus> =
        installer.status(root, endpoint(project)).map { s ->
            LuaMcpClientStatus(
                client = s.client.toApi(),
                configFile = s.configFile,
                detected = s.detected,
                installed = s.installed,
                outdated = s.outdated,
                legacy = s.legacy,
                error = s.error,
            )
        }

    override fun install(project: Project, root: Path, clients: Collection<LuaMcpClient>): List<LuaMcpInstallResult> {
        val endpoint = endpoint(project)
        val results = installer.install(root, endpoint, clients.map { it.toKind() }).map { it.toApi() }
        results.forEach {
            log.info("mcp.install client=${it.client} file=${it.configFile} url=${endpoint.url} name=${endpoint.serverName} success=${it.success} ${it.message.orEmpty()}")
        }
        tools.fireChanged()
        return results
    }

    override fun uninstall(project: Project, root: Path, clients: Collection<LuaMcpClient>): List<LuaMcpInstallResult> {
        val results = installer.uninstall(root, endpoint(project), clients.map { it.toKind() }).map { it.toApi() }
        tools.fireChanged()
        return results
    }

    override fun recentCalls(limit: Int): List<LuaMcpCallRecord> =
        tools.mcp.callLog.recent(limit).map {
            LuaMcpCallRecord(
                timestampMillis = it.timestampMillis,
                tool = it.tool,
                argsSummary = it.argsSummary,
                resultSummary = it.resultSummary,
                success = it.success,
                clientName = it.clientName,
                sessionId = it.sessionId,
            )
        }

    override fun revokeAgentControl() {
        tools.mcp.policy.revokeAll()
        log.info("mcp.control.revoked")
    }

    override fun clearAgentBreakpoints(project: Project) {
        val backend = LuaMcpBackendProvider.backendFor(project) ?: return
        backend.removeBreakpoints(BreakpointFilter(all = true)).whenComplete { n, e ->
            if (e != null) log.warn("mcp.breakpoints.clear.failed", e) else log.info("mcp.breakpoints.cleared count=$n")
        }
    }

    /** 没有 P4CONFIG 文件的 Perforce 工作区：问 p4 自己（和 UEToVS 一样），2 秒超时，没装 p4 就算了。 */
    private fun p4ClientRoot(dir: Path): Path? = try {
        val process = ProcessBuilder("p4", "-ztag", "-F", "%clientRoot%", "info")
            .directory(dir.toFile())
            .redirectErrorStream(true)
            .start()
        if (!process.waitFor(2, TimeUnit.SECONDS)) {
            process.destroyForcibly()
            null
        } else {
            val out = process.inputStream.bufferedReader().readText().trim().lines().firstOrNull()?.trim()
            if (process.exitValue() == 0 && !out.isNullOrEmpty() && !out.startsWith("Perforce client error")) {
                Path.of(out).takeIf { Files.isDirectory(it) }
            } else null
        }
    } catch (e: Exception) {
        null
    }

    private fun LuaMcpClient.toKind(): McpClientKind = McpClientKind.valueOf(name)

    private fun McpClientKind.toApi(): LuaMcpClient = LuaMcpClient.valueOf(name)

    private fun McpInstallOutcome.toApi() = LuaMcpInstallResult(
        client = client.toApi(),
        configFile = configFile,
        success = success,
        message = message,
        manualSnippet = manualSnippet,
        created = created,
    )

    companion object {
        /** 「设置 → 工具 → EmmyLua 调试」（端口在这里改）。 */
        const val SETTINGS_ID = "emmylua.debug"
    }
}

