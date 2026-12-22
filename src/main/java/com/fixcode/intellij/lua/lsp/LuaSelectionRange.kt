package com.fixcode.intellij.lua.lsp

import com.fixcode.intellij.lua.lang.LuaLanguage
import com.intellij.codeInsight.editorActions.ExtendWordSelectionHandler
import com.intellij.codeInsight.editorActions.ExtendWordSelectionHandlerBase
import com.intellij.openapi.editor.Editor
import com.intellij.openapi.util.TextRange
import com.intellij.psi.PsiElement
import com.intellij.psi.PsiFile
import com.redhat.devtools.lsp4ij.LSPIJUtils
import com.redhat.devtools.lsp4ij.client.features.LSPSelectionRangeFeature
import org.eclipse.lsp4j.SelectionRange
import org.eclipse.lsp4j.SelectionRangeParams
import org.eclipse.lsp4j.TextDocumentIdentifier

/**
 * 关掉 LSP4IJ 自带的 selectionRange（双击选词、Ctrl+W 扩选）。
 *
 * LSP4IJ 0.21.0 在 IDE 选词的模态进度「正在选择给定偏移的单词…」里**不限时**地等服务器回包（传了 500ms 但没用上），
 * 判断能不能用时还会 `getServerCapabilitiesSync` 等服务器初始化完；emmylua_ls 在建索引或不回时整个编辑器就卡在那个框上。
 * 让出后 IDE 自带的按词选择照常工作，emmylua_ls 的扩选范围由 [LuaSelectionRangeHandler] 限时去取。
 */
class EmmyLuaSelectionRangeFeature : LSPSelectionRangeFeature() {
    override fun isEnabled(file: PsiFile): Boolean = false
}

/** 限时向 emmylua_ls 要 selectionRange；服务器没起来、不支持或超时就不给，IDE 用别的选择器（按词、按行、括号）。 */
class LuaSelectionRangeHandler : ExtendWordSelectionHandler {
    // 扁平 PSI 下每个元素都会被问一次，只在叶子（词法单元）上取，免得同一个位置请求好几遍
    override fun canSelect(e: PsiElement): Boolean = e.firstChild == null && e.language == LuaLanguage

    override fun select(e: PsiElement, editorText: CharSequence, cursorOffset: Int, editor: Editor): List<TextRange>? {
        val file = e.containingFile ?: return null
        val vf = file.virtualFile ?: return null
        val document = editor.document
        // 选词是用户等着的操作：等不到就只按词选
        val ranges = EmmyLuaClient.getInstance(file.project).ask(file, TIMEOUT_MS) { item ->
            val provider = item.serverCapabilities?.selectionRangeProvider
            if (provider == null || provider.isLeft && provider.left != true) return@ask null
            val uri = TextDocumentIdentifier(item.serverWrapper.toUriString(vf))
            item.server.textDocumentService.selectionRange(SelectionRangeParams(uri, listOf(LSPIJUtils.toPosition(cursorOffset, document))))
        } ?: return null

        val length = editorText.length
        val result = LinkedHashSet<TextRange>()
        for (top in ranges) {
            var r: SelectionRange? = top
            while (r != null) {
                val start = LSPIJUtils.toOffset(r.range.start, document)
                val end = LSPIJUtils.toOffset(r.range.end, document)
                if (start in 0..end && end <= length) {
                    val range = TextRange(start, end)
                    result.add(range)
                    // 和 LSP4IJ 一样再补一份扩到整行的，扩选能停在整行上
                    ExtendWordSelectionHandlerBase.expandToWholeLinesWithBlanks(editorText, range).filterNotNullTo(result)
                }
                r = r.parent
            }
        }
        return result.toList().ifEmpty { null }
    }

    private companion object {
        const val TIMEOUT_MS = 500L
    }
}
