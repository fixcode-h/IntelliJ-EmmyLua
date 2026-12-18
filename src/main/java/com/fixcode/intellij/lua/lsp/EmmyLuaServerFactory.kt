package com.fixcode.intellij.lua.lsp

import com.fixcode.intellij.lua.editor.EmmyLuaFoldingRangeFeature
import com.fixcode.intellij.lua.project.LuaLibraryRoots
import com.fixcode.intellij.lua.project.LuaSettings
import com.fixcode.intellij.lua.translation.EmmyLuaHoverFeature
import com.intellij.openapi.application.ApplicationManager
import com.intellij.openapi.project.Project
import com.redhat.devtools.lsp4ij.LanguageServerFactory
import com.redhat.devtools.lsp4ij.LanguageServerManager
import com.redhat.devtools.lsp4ij.client.LanguageClientImpl
import com.redhat.devtools.lsp4ij.client.features.LSPClientFeatures
import com.redhat.devtools.lsp4ij.server.StreamConnectionProvider

class EmmyLuaServerFactory : LanguageServerFactory {
    override fun createConnectionProvider(project: Project): StreamConnectionProvider = EmmyLuaServerConnection(project)
    override fun createLanguageClient(project: Project): LanguageClientImpl = EmmyLuaLanguageClient(project)

    /**
     * 悬停换成带注释翻译的（translation/TranslatedHover.kt）；翻译关着时和 LSP4IJ 的一样。
     * selectionRange、foldingRange 对 Lua 关掉、由插件限时去取：LSP4IJ 选词时不限时等它们，服务器一忙编辑器就卡住
     * （lsp/LuaSelectionRange.kt、editor/LuaFoldingBuilder.kt）。
     * 后台进度换成本地化、带阶段和估计百分比的（[EmmyLuaProgressFeature]）。
     * 默认项目开着就让 emmylua_ls 一直运行（设置「没有打开 Lua 文件时也保持 emmylua_ls 运行」）：LSP4IJ 默认在最后一个
     * Lua 文件关掉 5 秒后停掉它，再打开要整个重新加载工作区（大项目十几秒没有语义高亮）。关掉这个设置时按 plugin.xml 的
     * `lastDocumentDisconnectedTimeout`（30 分钟）停。见 docs/design/lsp-lifecycle.md。
     */
    override fun createClientFeatures(): LSPClientFeatures = object : LSPClientFeatures() {
        override fun keepServerAlive(): Boolean = LuaSettings.instance.keepServerRunning || super.keepServerAlive()
    }
        .setHoverFeature(EmmyLuaHoverFeature())
        .setSelectionRangeFeature(EmmyLuaSelectionRangeFeature())
        .setFoldingRangeFeature(EmmyLuaFoldingRangeFeature())
        .setProgressFeature(EmmyLuaProgressFeature())
        .setSemanticTokensFeature(EmmyLuaSemanticTokensFeature())
}

object EmmyLuaServer {
    /** 和 plugin.xml 里 `com.redhat.devtools.lsp4ij.server` 的 id 一致。 */
    const val ID = "emmylua"

    /** 设置变了（库目录、Lua 版本、服务器路径）：重启让 emmylua_ls 重新读配置、重建索引。 */
    fun restart(project: Project) {
        if (project.isDisposed) return
        EmmyLuaServerRecovery.getInstance(project).resetCrashCount()
        val manager = LanguageServerManager.getInstance(project)
        manager.stop(ID)
        manager.start(ID)
        // 库目录可能跟着变了：项目树「外部库」一起刷新（要碰磁盘和 VFS，放后台）
        ApplicationManager.getApplication().executeOnPooledThread { LuaLibraryRoots.getInstance(project).refresh() }
    }
}
