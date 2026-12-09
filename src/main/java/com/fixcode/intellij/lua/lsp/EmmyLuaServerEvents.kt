package com.fixcode.intellij.lua.lsp

import com.fixcode.intellij.lua.LuaBundle
import com.intellij.notification.NotificationGroupManager
import com.intellij.notification.NotificationType
import com.intellij.openapi.diagnostic.logger
import com.intellij.openapi.progress.ProgressIndicator
import com.intellij.openapi.project.Project
import java.util.Collections
import java.util.WeakHashMap
import java.util.concurrent.ConcurrentHashMap
import org.eclipse.lsp4j.DiagnosticSeverity
import org.eclipse.lsp4j.PublishDiagnosticsParams

/**
 * emmylua_ls 进程级别的事件：进度条的收尾和给用户的通知。
 *
 * emmylua_ls 崩了（栈溢出、panic 后退出）时不会再发 `$/progress` 的 end，LSP4IJ 的进度条就停在崩溃时的百分比，
 * 一直挂在「后台任务」里。这里记下各项目正在跑的进度条，服务器停止或在 stderr 里报崩溃时全部取消，
 * 并用 IDEA 通知（不是进度弹窗）告诉用户发生了什么、在分析哪个文件。
 */
internal object EmmyLuaServerEvents {
    private val LOG = logger<EmmyLuaServerEvents>()
    const val GROUP_ID = "EmmyLua Language Server"

    private val indicators = ConcurrentHashMap<Project, MutableSet<ProgressIndicator>>()

    /** 诊断工作区完成的通知每次服务器启动只发一次：之后编辑触发的重新诊断不再打扰。 */
    private val diagnoseNotified = ConcurrentHashMap.newKeySet<Project>()

    /** 各项目里有错误或警告的文件：uri → [错误数, 警告数]。 */
    private val problems = ConcurrentHashMap<Project, ConcurrentHashMap<String, ProblemCount>>()

    fun diagnosticsPublished(project: Project, params: PublishDiagnosticsParams) {
        val count = ProblemCount.of(params.diagnostics.map { it.severity })
        val files = problems.computeIfAbsent(project) { ConcurrentHashMap() }
        if (count.isEmpty) files.remove(params.uri) else files[params.uri] = count
    }

    fun progressStarted(project: Project, indicator: ProgressIndicator) {
        indicators.computeIfAbsent(project) { Collections.synchronizedSet(Collections.newSetFromMap(WeakHashMap())) }
            .add(indicator)
    }

    /** 服务器进程停了（包括崩溃后 LSP4IJ 收尾）：还在跑的进度条都结束掉。 */
    fun serverStopped(project: Project) {
        diagnoseNotified.remove(project)
        problems.remove(project)
        val running = indicators.remove(project) ?: return
        val list = synchronized(running) { running.toList() }
        var cancelled = 0
        for (indicator in list) {
            if (indicator.isRunning && !indicator.isCanceled) {
                runCatching { indicator.cancel() }
                cancelled++
            }
        }
        if (cancelled > 0) LOG.info("emmylua_ls 停止，结束 $cancelled 个未完成的进度条（${project.name}）")
    }

    /** stderr 里出现崩溃（栈溢出、panic）：结束进度条、通知用户。[file] 是崩溃时正在分析的文件（可能为空）。 */
    fun serverCrashed(project: Project, reason: String, file: String?) {
        LOG.warn("emmylua_ls 崩溃（${project.name}）：$reason${file?.let { "，文件 $it" } ?: ""}")
        serverStopped(project)
        if (project.isDisposed) return
        val content = if (file != null) LuaBundle.message("lsp.crash.file", reason, file)
        else LuaBundle.message("lsp.crash", reason)
        notify(project, LuaBundle.message("lsp.crash.title"), content, NotificationType.ERROR)
    }

    /** 诊断工作区跑完：没有错误和警告就不打扰（用户 2026-12-09），有才说一声有多少、在哪看。 */
    fun diagnoseFinished(project: Project) {
        if (project.isDisposed || !diagnoseNotified.add(project)) return
        val files = problems[project]?.values?.toList().orEmpty()
        val total = files.fold(ProblemCount(0, 0)) { sum, count -> sum + count }
        if (total.isEmpty) return
        notify(
            project,
            LuaBundle.message("lsp.progress.diagnose.title"),
            LuaBundle.message("lsp.diagnose.problems", files.size, total.errors, total.warnings),
            if (total.errors > 0) NotificationType.WARNING else NotificationType.INFORMATION,
        )
    }

    private fun notify(project: Project, title: String, content: String, type: NotificationType) {
        runCatching {
            NotificationGroupManager.getInstance().getNotificationGroup(GROUP_ID)
                .createNotification(title, content, type)
                .notify(project)
        }.onFailure { LOG.warn("EmmyLua 通知失败", it) }
    }
}

/** 一个文件（或合计）的错误数和警告数；提示、信息级别的不算问题。 */
internal data class ProblemCount(val errors: Int, val warnings: Int) {
    val isEmpty: Boolean get() = errors == 0 && warnings == 0

    operator fun plus(other: ProblemCount) = ProblemCount(errors + other.errors, warnings + other.warnings)

    companion object {
        /** LSP 里没写级别的诊断由客户端定，LSP4IJ 当错误显示，这里也算错误。 */
        fun of(severities: List<DiagnosticSeverity?>) = ProblemCount(
            severities.count { it == null || it == DiagnosticSeverity.Error },
            severities.count { it == DiagnosticSeverity.Warning },
        )
    }
}
