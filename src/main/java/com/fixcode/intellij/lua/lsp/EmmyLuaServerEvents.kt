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

    fun progressStarted(project: Project, indicator: ProgressIndicator) {
        indicators.computeIfAbsent(project) { Collections.synchronizedSet(Collections.newSetFromMap(WeakHashMap())) }
            .add(indicator)
    }

    /** 服务器进程停了（包括崩溃后 LSP4IJ 收尾）：还在跑的进度条都结束掉。 */
    fun serverStopped(project: Project) {
        diagnoseNotified.remove(project)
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

    fun diagnoseFinished(project: Project) {
        if (project.isDisposed || !diagnoseNotified.add(project)) return
        notify(project, LuaBundle.message("lsp.progress.diagnose.title"), LuaBundle.message("lsp.diagnose.done"), NotificationType.INFORMATION)
    }

    private fun notify(project: Project, title: String, content: String, type: NotificationType) {
        runCatching {
            NotificationGroupManager.getInstance().getNotificationGroup(GROUP_ID)
                .createNotification(title, content, type)
                .notify(project)
        }.onFailure { LOG.warn("EmmyLua 通知失败", it) }
    }
}
