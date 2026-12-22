package com.fixcode.intellij.lua.lsp

import com.google.gson.JsonObject
import com.intellij.openapi.project.Project
import com.redhat.devtools.lsp4ij.client.LanguageClientImpl
import org.eclipse.lsp4j.PublishDiagnosticsParams

class EmmyLuaLanguageClient(project: Project) : LanguageClientImpl(project) {
    /** emmylua_ls 初始化时按 section `emmylua` 取配置（`workspace/configuration`）。 */
    override fun createSettings(): Any = JsonObject().apply {
        add(EmmyLuaWorkspaceConfig.SECTION, EmmyLuaWorkspaceConfig.build(project))
    }

    /** 记下各文件的错误、警告数，诊断工作区结束时只在有问题时才通知（[EmmyLuaServerEvents.diagnoseFinished]）。 */
    override fun publishDiagnostics(diagnostics: PublishDiagnosticsParams) {
        EmmyLuaServerEvents.getInstance(project).diagnosticsPublished(diagnostics)
        super.publishDiagnostics(diagnostics)
    }
}
