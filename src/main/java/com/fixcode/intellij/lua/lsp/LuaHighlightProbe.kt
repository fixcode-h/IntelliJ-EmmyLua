package com.fixcode.intellij.lua.lsp

import com.intellij.openapi.application.ReadAction
import com.intellij.openapi.editor.ex.RangeHighlighterEx
import com.intellij.openapi.editor.impl.DocumentMarkupModel
import com.intellij.openapi.fileEditor.FileEditorManager
import com.intellij.openapi.project.ProjectManager

/**
 * 给 IDE 自动化测试（modules/ide-tests）用：一次调用取回当前编辑器上的高亮概况，
 * 测试经 Driver 远程调用，逐个高亮取配色键要几千次往返，采样一次就要几秒。
 */
object LuaHighlightProbe {
    /** `文件名 lua=语义着色条数 other={其他配色键=条数}`；没有打开的编辑器时返回 `no editor`。 */
    @JvmStatic
    fun summary(): String = ReadAction.compute<String, RuntimeException> {
        val project = ProjectManager.getInstance().openProjects.firstOrNull() ?: return@compute "no project"
        val editor = FileEditorManager.getInstance(project).selectedTextEditor ?: return@compute "no editor"
        val keys = DocumentMarkupModel.forDocument(editor.document, project, false).allHighlighters
            .map { (it as? RangeHighlighterEx)?.textAttributesKey?.externalName ?: "-" }
        val lua = keys.count { it.startsWith("LUA_") }
        val other = keys.filterNot { it.startsWith("LUA_") }.groupingBy { it }.eachCount().toSortedMap()
        "${editor.virtualFile?.name} lua=$lua other=$other"
    }

    /** 第一遍着色直连的经过（[LuaFirstOpenTokens.trace]）。 */
    @JvmStatic
    fun firstOpenTrace(): String = LuaFirstOpenTokens.traceText()
}
