package com.fixcode.intellij.lua.debug.mcp

import com.intellij.openapi.project.Project
import com.intellij.openapi.project.ProjectCloseListener
import com.intellij.openapi.startup.ProjectActivity

/**
 * 插件 MCP 服务的起停：第一个项目打开时起服务，之后每开、关一个项目更新登记（别的 IDE 按它把请求转过来）。
 * 服务本身随应用级的 [LuaDebugMcpTools] 释放而关闭。
 */
class LuaMcpServerStartup : ProjectActivity {
    override suspend fun execute(project: Project) {
        LuaDebugMcpTools.getInstance().ensureStarted()
    }
}

class LuaMcpServerProjectListener : ProjectCloseListener {
    override fun projectClosed(project: Project) {
        LuaDebugMcpTools.getInstance().publish()
    }
}
