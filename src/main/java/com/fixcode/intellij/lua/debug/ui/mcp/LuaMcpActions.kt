package com.fixcode.intellij.lua.debug.ui.mcp

import com.intellij.openapi.actionSystem.ActionUpdateThread
import com.intellij.openapi.actionSystem.AnActionEvent
import com.intellij.openapi.project.DumbAwareAction
import com.intellij.openapi.ui.Messages
import com.fixcode.intellij.lua.debug.api.LuaMcpService
import com.fixcode.intellij.lua.debug.ui.LuaDebugBundle

/** Tools > EmmyLua 调试 > 安装 MCP 到项目…：把插件 MCP 服务的地址写进本项目各 Agent 的配置。 */
class InstallMcpAction : DumbAwareAction(
    LuaDebugBundle.message("action.installMcp"),
    LuaDebugBundle.message("action.installMcp.description"),
    null,
) {
    override fun actionPerformed(e: AnActionEvent) {
        LuaMcpInstallDialog.show(e.project ?: return)
    }

    override fun update(e: AnActionEvent) {
        e.presentation.isEnabledAndVisible = e.project != null && LuaMcpService.getInstance()?.serverState()?.available == true
    }

    override fun getActionUpdateThread() = ActionUpdateThread.BGT
}

/** Tools > EmmyLua 调试 > MCP 设置…：打开「设置 → 工具 → EmmyLua 调试」（端口、安装状态），关掉后服务没在跑就再起一次。 */
class OpenMcpServerSettingsAction : DumbAwareAction(
    LuaDebugBundle.message("action.openMcpSettings"),
    LuaDebugBundle.message("action.openMcpSettings.description"),
    null,
) {
    override fun actionPerformed(e: AnActionEvent) {
        LuaMcpService.getInstance()?.openServerSettings(e.project)
    }

    override fun update(e: AnActionEvent) {
        e.presentation.isEnabledAndVisible = LuaMcpService.getInstance()?.serverState()?.available == true
    }

    override fun getActionUpdateThread() = ActionUpdateThread.BGT
}

/** Tools > EmmyLua 调试 > MCP 状态：插件的 MCP 服务在没在跑、地址、提供了哪些工具。 */
class ShowMcpStatusAction : DumbAwareAction(
    LuaDebugBundle.message("action.mcpStatus"),
    LuaDebugBundle.message("action.mcpStatus.description"),
    null,
) {
    override fun actionPerformed(e: AnActionEvent) {
        Messages.showInfoMessage(e.project, LuaMcpStatusText.describe(), LuaDebugBundle.message("action.mcpStatus"))
    }

    override fun getActionUpdateThread() = ActionUpdateThread.BGT
}

/** 状态的一句话说明，设置页和「MCP 状态」共用。 */
object LuaMcpStatusText {
    fun describe(): String {
        val service = LuaMcpService.getInstance() ?: return LuaDebugBundle.message("mcp.error.noService")
        val s = service.serverState()
        return when {
            !s.available -> LuaDebugBundle.message("mcp.state.unavailable")
            !s.running -> LuaDebugBundle.message("mcp.state.stopped", s.error?.let { "$it " } ?: "")
            else -> LuaDebugBundle.message(
                "mcp.state.running", s.actualUrl?.let { "${s.url} → $it" } ?: s.url ?: "", service.toolNames().joinToString(", "), s.activeClients,
            )
        }
    }
}
