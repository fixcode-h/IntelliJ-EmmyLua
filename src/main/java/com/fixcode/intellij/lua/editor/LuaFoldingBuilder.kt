package com.fixcode.intellij.lua.editor

import com.fixcode.intellij.lua.lsp.LuaSelectionRangeHandler
import com.intellij.codeInsight.folding.CodeFoldingSettings
import com.intellij.lang.ASTNode
import com.intellij.lang.folding.CustomFoldingBuilder
import com.intellij.lang.folding.FoldingDescriptor
import com.intellij.openapi.editor.Document
import com.intellij.openapi.progress.ProcessCanceledException
import com.intellij.openapi.util.Key
import com.intellij.openapi.util.TextRange
import com.intellij.psi.PsiElement
import com.intellij.psi.PsiFile
import com.redhat.devtools.lsp4ij.client.features.LSPFoldingRangeFeature
import com.redhat.devtools.lsp4ij.features.foldingRange.LSPFoldingRangeBuilder
import org.eclipse.lsp4j.FoldingRange
import org.eclipse.lsp4j.FoldingRangeKind
import org.eclipse.lsp4j.FoldingRangeRequestParams
import org.eclipse.lsp4j.TextDocumentIdentifier

/**
 * 关掉 LSP4IJ 对 Lua 的 foldingRange，折叠区由 [LuaFoldingBuilder] 限时去取。
 *
 * LSP4IJ 0.21.0 全局注册的 `LSPCodeBlockExtendWordSelectionHandler`（双击选词、Ctrl+W、Ctrl+点击都会经过）
 * 在「正在选择给定偏移的单词…」模态框里调 `LSPFoldingRangeBuilder.getFoldingRanges(file, 500)`，
 * 但那个 500ms 没用上，`awaitWithCheckCanceled` 一直等到 emmylua_ls 回包；服务器在建索引、忙或卡住时编辑器就卡在那个框上。
 * 它只在这个功能开着时才取（`isFoldingRangesAvailable`），所以对 Lua 关掉，选词时不再等服务器。
 */
class EmmyLuaFoldingRangeFeature : LSPFoldingRangeFeature() {
    override fun isEnabled(file: PsiFile): Boolean = false
}

/**
 * Lua 的折叠区：限时向 emmylua_ls 要 foldingRange，去掉 `imports` 一类。
 *
 * - 不经 LSP4IJ 的折叠功能（对 Lua 关掉了，见 [EmmyLuaFoldingRangeFeature]），自己发请求，最多等 [TIMEOUT_MS]；
 *   超时或服务器没起来时用这个文件上次取到的结果，折叠区不会因为服务器忙一下就全部消失。
 * - emmylua_ls 把文件开头连续的 `local X = require(...)` 合成一个 imports 折叠区，IDE 又默认折叠 imports，
 *   打开文件时 require 那几行就缩成「imports ...」，看不到引了哪些模块（用户 2026-11-26 要求不折叠）。
 *   只改「默认折叠」不够：折叠区还在，手一碰又收起来，所以整块不产生。
 */
class LuaFoldingBuilder : CustomFoldingBuilder() {
    override fun buildLanguageFoldRegions(descriptors: MutableList<FoldingDescriptor>, root: PsiElement, document: Document, quick: Boolean) {
        // 和 LSP4IJ 一样：打开文件时的快速一遍不等服务器
        if (quick) return
        val file = root.containingFile ?: return
        val ranges = fetch(file) ?: file.getUserData(LAST_RANGES) ?: return
        val collapseHeader = CodeFoldingSettings.getInstance().COLLAPSE_FILE_HEADER
        for (range in ranges) {
            if (range.kind == FoldingRangeKind.Imports) continue
            val textRange = textRange(range, file, document) ?: continue
            if (textRange.length <= 0) continue
            descriptors.add(
                FoldingDescriptor(
                    root.node, textRange, null, emptySet<Any>(), false, range.collapsedText,
                    collapseHeader && range.kind == FoldingRangeKind.Comment && range.startLine == 0,
                )
            )
        }
    }

    /** 向 emmylua_ls 要 foldingRange；服务器没起来、不支持或超时返回 null。 */
    private fun fetch(file: PsiFile): List<FoldingRange>? {
        val vf = file.virtualFile ?: return null
        val item = LuaSelectionRangeHandler.runningServer(file.project) ?: return null
        val provider = item.serverCapabilities?.foldingRangeProvider ?: return null
        if (provider.isLeft && provider.left != true) return null
        val server = item.server ?: return null
        val params = FoldingRangeRequestParams(TextDocumentIdentifier(item.serverWrapper.toUriString(vf)))
        val ranges = LuaSelectionRangeHandler.await(server.textDocumentService.foldingRange(params), TIMEOUT_MS) ?: return null
        file.putUserData(LAST_RANGES, ranges)
        return ranges
    }

    /** 上次的结果可能对着旧文本，行号越界的那几个跳过。 */
    private fun textRange(range: FoldingRange, file: PsiFile, document: Document): TextRange? = try {
        if (range.startLine >= document.lineCount) null
        else LSPFoldingRangeBuilder.getTextRange(range, file, document, null, null)
    } catch (e: ProcessCanceledException) {
        throw e
    } catch (_: IndexOutOfBoundsException) {
        null
    }

    override fun getLanguagePlaceholderText(node: ASTNode, range: TextRange): String? = null

    // 默认折叠已经写在每个折叠区上
    override fun isRegionCollapsedByDefault(node: ASTNode): Boolean = false

    // 和 LSP4IJ 的折叠一样不在索引时跑
    override fun isDumbAware(): Boolean = false

    companion object {
        /** 折叠在后台算，可以比选词等得久；再久就先用上次的结果，文件再变时重算。 */
        const val TIMEOUT_MS = 3000L

        private val LAST_RANGES = Key.create<List<FoldingRange>>("emmylua.lastFoldingRanges")
    }
}
