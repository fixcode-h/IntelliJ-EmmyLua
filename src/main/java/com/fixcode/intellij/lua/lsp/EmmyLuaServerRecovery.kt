package com.fixcode.intellij.lua.lsp

import com.fixcode.intellij.lua.LuaBundle
import com.fixcode.intellij.lua.lang.LuaFileType
import com.fixcode.intellij.lua.project.LuaSettings
import com.google.gson.JsonObject
import com.intellij.codeInsight.daemon.DaemonCodeAnalyzer
import com.intellij.ide.actions.RevealFileAction
import com.intellij.notification.NotificationAction
import com.intellij.notification.NotificationType
import com.intellij.openapi.application.ApplicationActivationListener
import com.intellij.openapi.application.ApplicationManager
import com.intellij.openapi.application.runReadAction
import com.intellij.openapi.components.Service
import com.intellij.openapi.components.service
import com.intellij.openapi.components.serviceIfCreated
import com.intellij.openapi.diagnostic.logger
import com.intellij.openapi.fileEditor.FileEditorManager
import com.intellij.openapi.project.Project
import com.intellij.openapi.project.ProjectManager
import com.intellij.openapi.vfs.VirtualFile
import com.intellij.openapi.wm.IdeFrame
import com.intellij.psi.PsiManager
import com.intellij.util.concurrency.AppExecutorUtil
import com.redhat.devtools.lsp4ij.LanguageServerManager
import com.redhat.devtools.lsp4ij.LanguageServersRegistry
import com.redhat.devtools.lsp4ij.ServerStatus
import java.nio.file.Files
import java.util.concurrent.TimeUnit
import java.util.concurrent.TimeoutException
import java.util.concurrent.atomic.AtomicBoolean
import org.eclipse.lsp4j.ExecuteCommandParams
import org.eclipse.lsp4j.services.LanguageServer

/**
 * emmylua_ls 掉线后的恢复（设计见 docs/design/lsp-lifecycle.md 第 3 节）。
 *
 * - 进程自己退出（崩溃、被结束）：1 秒后重新启动，不等用户操作；10 分钟内第 3 次就停下来交给用户（[CrashLoopGuard]）。
 * - 启动后和工作区加载完时，对所有打开的 Lua 文件重跑高亮：LSP4IJ 意外退出时断开了全部文件，重启后只连发请求的那个，
 *   加载完的 `semanticTokens/refresh` 也只刷新已连接的文件，其他编辑器会一直没颜色。
 * - IDEA 回到前台时检查一次（兜底）：没在运行就拉起来，被 LSP4IJ 禁用了就提示重新启用，
 *   在运行就发 `emmy.ping`，不响应时只提示、不自动杀（可能只是在算一个慢文件，杀掉要整个重新加载）。
 *
 * 这个服务在 emmylua_ls 第一次启动时创建（[EmmyLuaServerConnection]），前台检查只看创建过它的项目，
 * 所以不会在没有 Lua 的项目里启动服务器。
 */
@Service(Service.Level.PROJECT)
class EmmyLuaServerRecovery(private val project: Project) {
    private val guard = CrashLoopGuard()

    /** 崩溃太频繁，不再自动重启，等用户点「重启」。 */
    @Volatile
    private var gaveUp = false

    @Volatile
    private var hangReported = false

    @Volatile
    private var disabledReported = false

    @Volatile
    private var lastCheck = 0L
    private val checking = AtomicBoolean()

    /** 新进程开始启动（[EmmyLuaServerConnection.start]）。 */
    fun serverStarting() {
        hangReported = false
        disabledReported = false
    }

    /** 进程不是 IDE 停的，自己退出了。在 LSP4IJ 收尾之前、它的进程线程上调用。 */
    fun onUnexpectedExit(exit: ServerExit, uptimeMs: Long, stderrTail: List<String>) {
        LOG.warn(buildString {
            append("emmylua_ls 自己退出了（${project.name}）：${exit.describe()}，运行了 ${uptimeMs / 1000} 秒")
            exit.file?.let { append("，最后在分析 ").append(it) }
            if (stderrTail.isNotEmpty()) append("\nstderr 最后几行：\n").append(stderrTail.joinToString("\n"))
        })
        if (project.isDisposed) return
        if (!guard.recordExit()) {
            gaveUp = true
            EmmyLuaServerEvents.notify(
                project,
                LuaBundle.message("lsp.crash.title"),
                LuaBundle.message("lsp.crash.gaveUp", guard.recentExits(), describe(exit)),
                NotificationType.ERROR,
                restartAction(),
                openLogsAction(),
            )
            return
        }
        if (exit.kind.crash) {
            EmmyLuaServerEvents.notify(
                project,
                LuaBundle.message("lsp.crash.title"),
                if (exit.file != null) LuaBundle.message("lsp.crash.file", exit.describe(), exit.file)
                else LuaBundle.message("lsp.crash", exit.describe()),
                NotificationType.ERROR,
                openLogsAction(),
            )
        }
        AppExecutorUtil.getAppScheduledExecutorService().schedule(
            { recover("退出后自动重启") }, RESTART_DELAY_MS, TimeUnit.MILLISECONDS,
        )
    }

    /** 工作区加载完（[EmmyLuaProgressFeature]）：不靠 LSP4IJ 只刷已连接文件的 refresh，自己重跑所有 Lua 编辑器的高亮。 */
    fun workspaceLoaded() = rehighlightOpenFiles()

    /** 设置变更或用户手动重启：重新计算崩溃次数。 */
    fun resetCrashCount() {
        guard.reset()
        gaveUp = false
        hangReported = false
    }

    /** IDEA 回到前台。同一个项目 30 秒内只查一次，查的时候不占界面线程。 */
    fun checkOnActivation() {
        val now = System.currentTimeMillis()
        if (now - lastCheck < CHECK_INTERVAL_MS || !checking.compareAndSet(false, true)) return
        lastCheck = now
        ApplicationManager.getApplication().executeOnPooledThread {
            try {
                check()
            } catch (e: Exception) {
                LOG.warn("检查 emmylua_ls 状态失败", e)
            } finally {
                checking.set(false)
            }
        }
    }

    private fun check() {
        if (project.isDisposed) return
        if (!LuaSettings.instance.keepServerRunning && openLuaFiles().isEmpty()) return
        if (!isEnabled()) {
            if (!disabledReported) {
                disabledReported = true
                LOG.warn("emmylua_ls 被 LSP4IJ 禁用了（${project.name}）")
                EmmyLuaServerEvents.notify(
                    project,
                    LuaBundle.message("lsp.disabled.title"),
                    LuaBundle.message("lsp.disabled"),
                    NotificationType.WARNING,
                    enableAction(),
                )
            }
            return
        }
        when (status()) {
            ServerStatus.started -> probe()
            ServerStatus.stopped, ServerStatus.none, null -> if (!gaveUp) recover("回到 IDE 时发现它没在运行")
            else -> {} // 正在启动、正在停止
        }
    }

    private fun recover(reason: String) {
        if (project.isDisposed || gaveUp || !isEnabled()) return
        if (!LuaSettings.instance.keepServerRunning && openLuaFiles().isEmpty()) {
            LOG.info("emmylua_ls 没在运行，也没有打开的 Lua 文件，等打开时再启动（${project.name}）")
            return
        }
        when (status()) {
            // 期间编辑器的请求已经让 LSP4IJ 自己拉起来了：再 start 会把正在启动的重启一遍
            ServerStatus.starting, ServerStatus.started -> {}
            else -> {
                LOG.info("重新启动 emmylua_ls：$reason（${project.name}）")
                runCatching { LanguageServerManager.getInstance(project).start(EmmyLuaServer.ID) }
                    .onFailure { LOG.warn("重新启动 emmylua_ls 失败", it) }
            }
        }
        rehighlightOpenFiles()
    }

    /** 两层 `emmy.ping`：先问主循环（加载中也秒回），再问分析（要拿分析读锁）。 */
    private fun probe() {
        val item = runCatching {
            LanguageServerManager.getInstance(project).getLanguageServer(EmmyLuaServer.ID).get(2, TimeUnit.SECONDS)
        }.getOrNull() ?: return
        when (ping(item.server, analysis = false, MAIN_PING_SECONDS)) {
            Ping.TIMEOUT -> {
                // 旧版 emmylua_ls（设置里指定的）没有主循环里的 ping，加载、诊断时会排队
                if (!EmmyLuaServerEvents.hasRunningProgress(project)) suspect(LuaBundle.message("lsp.unresponsive.main", MAIN_PING_SECONDS))
                return
            }
            Ping.OK -> {}
            Ping.LOADING, Ping.FAILED -> return
        }
        if (EmmyLuaServerEvents.hasRunningProgress(project)) return
        when (ping(item.server, analysis = true, ANALYSIS_PING_SECONDS)) {
            Ping.TIMEOUT -> if (!EmmyLuaServerEvents.hasRunningProgress(project)) {
                suspect(LuaBundle.message("lsp.unresponsive.analysis", ANALYSIS_PING_SECONDS))
            }
            Ping.OK -> hangReported = false
            else -> {}
        }
    }

    private enum class Ping { OK, LOADING, TIMEOUT, FAILED }

    private fun ping(server: LanguageServer, analysis: Boolean, seconds: Long): Ping {
        val args: List<Any> = if (analysis) listOf(JsonObject().apply { addProperty("analysis", true) }) else emptyList()
        val future = server.workspaceService.executeCommand(ExecuteCommandParams(PING_COMMAND, args))
        return try {
            if (flag(future.get(seconds, TimeUnit.SECONDS), "loading")) Ping.LOADING else Ping.OK
        } catch (e: TimeoutException) {
            future.cancel(true)
            Ping.TIMEOUT
        } catch (e: Exception) {
            // 连接正在关、服务器回了错误：都说明它在回话，不算卡住
            Ping.FAILED
        }
    }

    private fun suspect(detail: String) {
        if (hangReported) return
        hangReported = true
        LOG.warn("emmylua_ls 疑似卡住（${project.name}）：$detail")
        EmmyLuaServerEvents.notify(
            project,
            LuaBundle.message("lsp.unresponsive.title"),
            LuaBundle.message("lsp.unresponsive", detail),
            NotificationType.WARNING,
            restartAction(),
        )
    }

    private fun rehighlightOpenFiles() {
        ApplicationManager.getApplication().invokeLater({
            val files = openLuaFiles()
            if (files.isEmpty()) return@invokeLater
            val psiManager = PsiManager.getInstance(project)
            val daemon = DaemonCodeAnalyzer.getInstance(project)
            for (file in files) {
                runReadAction { if (file.isValid) psiManager.findFile(file) else null }?.let { daemon.restart(it) }
            }
        }, project.disposed)
    }

    private fun openLuaFiles(): List<VirtualFile> =
        if (project.isDisposed) emptyList()
        else FileEditorManager.getInstance(project).openFiles.filter { it.fileType == LuaFileType }

    private fun status(): ServerStatus? =
        runCatching { LanguageServerManager.getInstance(project).getServerStatus(EmmyLuaServer.ID) }.getOrNull()

    private fun isEnabled(): Boolean = runCatching {
        LanguageServersRegistry.getInstance().getServerDefinition(EmmyLuaServer.ID)?.isEnabled(project)
    }.getOrNull() != false

    private fun describe(exit: ServerExit): String =
        exit.file?.let { "${exit.describe()}，在分析 $it" } ?: exit.describe()

    private fun restartAction() = NotificationAction.createSimpleExpiring(LuaBundle.message("lsp.action.restart")) {
        resetCrashCount()
        EmmyLuaServer.restart(project)
        rehighlightOpenFiles()
    }

    private fun enableAction() = NotificationAction.createSimpleExpiring(LuaBundle.message("lsp.action.enable")) {
        resetCrashCount()
        disabledReported = false
        runCatching {
            LanguageServersRegistry.getInstance().getServerDefinition(EmmyLuaServer.ID)?.setEnabled(true, project)
            LanguageServerManager.getInstance(project)
                .start(EmmyLuaServer.ID, LanguageServerManager.StartOptions().setWillEnable(true))
        }.onFailure { LOG.warn("重新启用 emmylua_ls 失败", it) }
        rehighlightOpenFiles()
    }

    private fun openLogsAction() = NotificationAction.createSimple(LuaBundle.message("lsp.action.openLogs")) {
        val dir = EmmyLuaServerLocator.logDir()
        if (dir != null && Files.isDirectory(dir)) RevealFileAction.openDirectory(dir.toFile())
    }

    companion object {
        private val LOG = logger<EmmyLuaServerRecovery>()
        const val PING_COMMAND = "emmy.ping"
        private const val RESTART_DELAY_MS = 1_000L
        private const val CHECK_INTERVAL_MS = 30_000L
        private const val MAIN_PING_SECONDS = 5L
        private const val ANALYSIS_PING_SECONDS = 10L

        fun getInstance(project: Project): EmmyLuaServerRecovery = project.service()

        /** `executeCommand` 的结果 LSP4J 读成 Map（有时是 JsonObject）。 */
        internal fun flag(result: Any?, name: String): Boolean = when (result) {
            is Map<*, *> -> result[name] == true
            is JsonObject -> result.get(name)?.takeIf { it.isJsonPrimitive }?.asBoolean == true
            else -> false
        }
    }
}

/** IDEA 回到前台时，对启动过 emmylua_ls 的项目查一次（[EmmyLuaServerRecovery.checkOnActivation]）。 */
class EmmyLuaActivationListener : ApplicationActivationListener {
    override fun applicationActivated(ideFrame: IdeFrame) {
        for (project in ProjectManager.getInstance().openProjects) {
            if (!project.isDisposed) project.serviceIfCreated<EmmyLuaServerRecovery>()?.checkOnActivation()
        }
    }
}
