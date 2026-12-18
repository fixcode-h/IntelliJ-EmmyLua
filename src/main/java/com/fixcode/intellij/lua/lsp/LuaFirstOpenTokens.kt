package com.fixcode.intellij.lua.lsp

import com.fixcode.intellij.lua.lang.LuaFileType
import com.fixcode.intellij.lua.lang.LuaLanguage
import com.intellij.codeHighlighting.RainbowHighlighter
import com.intellij.codeInsight.daemon.DaemonCodeAnalyzer
import com.intellij.codeInsight.daemon.impl.HighlightInfo
import com.intellij.codeInsight.daemon.impl.HighlightVisitor
import com.intellij.codeInsight.daemon.impl.analysis.HighlightInfoHolder
import com.intellij.openapi.application.ApplicationManager
import com.intellij.openapi.application.runReadAction
import com.intellij.openapi.diagnostic.logger
import com.intellij.openapi.editor.Document
import com.intellij.openapi.editor.colors.TextAttributesKey
import com.intellij.openapi.fileEditor.FileDocumentManager
import com.intellij.openapi.fileEditor.FileEditorManager
import com.intellij.openapi.fileEditor.FileEditorManagerListener
import com.intellij.openapi.project.Project
import com.intellij.openapi.util.Key
import com.intellij.openapi.vfs.VirtualFile
import com.intellij.psi.PsiElement
import com.intellij.psi.PsiFile
import com.intellij.psi.PsiManager
import com.intellij.util.concurrency.AppExecutorUtil
import com.redhat.devtools.lsp4ij.LSPFileSupport
import com.redhat.devtools.lsp4ij.LSPIJUtils
import com.redhat.devtools.lsp4ij.client.features.LSPSemanticTokensFeature
import org.eclipse.lsp4j.Position
import org.eclipse.lsp4j.SemanticTokensLegend
import org.eclipse.lsp4j.SemanticTokensParams
import org.eclipse.lsp4j.TextDocumentIdentifier
import java.util.concurrent.TimeUnit

/**
 * 刚打开的 Lua 文件第一遍语义着色不经 LSP4IJ。
 *
 * LSP4IJ 发完 didOpen 固定睡 500ms 才放行这个文件的任何请求（`DocumentContentSynchronizer.WAIT_AFTER_SENDING_DID_OPEN`，
 * 写死的常量），而 emmylua_ls 十几毫秒就能回着色：实测打开文件到出颜色 0.6–1.1 秒，其中 0.5 秒是这次等待。
 * 文件和磁盘上一样时 emmylua_ls 的索引里已经有它，不用等 didOpen，所以第一遍由 [LuaFirstOpenHighlightVisitor]
 * 直接向 emmylua_ls 要着色，这一遍里 LSP4IJ 的着色让出（[EmmyLuaSemanticTokensFeature]）；出完就交还给 LSP4IJ
 * 并再跑一遍高亮，之后（编辑、刷新）都是 LSP4IJ 按文档同步的顺序去要。emmylua_ls 对没变的文件直接回上次的结果，
 * 交还后那一遍不重算。
 */
object LuaFirstOpenTokens {
    private class State(val startedNanos: Long, @Volatile var done: Boolean)

    private val STATE = Key.create<State>("emmylua.firstOpenTokens")
    private val LOG = logger<LuaFirstOpenTokens>()

    /** 这么久还没出第一遍（IDE 很忙）就交还给 LSP4IJ。 */
    private const val EXPIRE_MS = 3000L

    /** 同一个文件的两次打开事件（打开前、打开后）只算一次。 */
    private const val REOPEN_MS = 5000L

    /** 交还后隔一会儿再跑高亮：让第一遍的结果先落到编辑器上。 */
    private const val HANDOVER_REHIGHLIGHT_MS = 400L

    /** 直接要着色最多等这么久，超过就交还给 LSP4IJ。 */
    const val REQUEST_TIMEOUT_MS = 1500L

    /** 这个文件的第一遍着色正由插件直接取（LSP4IJ 的着色这时让出）。 */
    fun isPending(file: VirtualFile?): Boolean {
        val state = file?.getUserData(STATE) ?: return false
        return !state.done && elapsedMs(state) < EXPIRE_MS
    }

    /** 文件正要打开：服务器在运行、文件没有未保存的改动时由插件取第一遍着色。 */
    fun begin(project: Project, file: VirtualFile) {
        if (file.fileType != LuaFileType || project.isDisposed) return
        file.getUserData(STATE)?.let { if (elapsedMs(it) < REOPEN_MS) return }
        if (LuaSelectionRangeHandler.runningServer(project) == null) return trace("${file.name}: 打开时服务器没在运行，着色走 LSP4IJ")
        if (FileDocumentManager.getInstance().isFileModified(file)) return trace("${file.name}: 打开时有未保存的改动，着色走 LSP4IJ")
        val state = State(System.nanoTime(), false)
        file.putUserData(STATE, state)
        trace("${file.name}: 第一遍着色由插件直连")
        // 第一遍一直没跑完（没有编辑器、IDE 很忙）也要交还，否则 LSP4IJ 那边留着一份「没有着色」的结果
        AppExecutorUtil.getAppScheduledExecutorService().schedule({ handOver(project, file, state) }, EXPIRE_MS, TimeUnit.MILLISECONDS)
    }

    /** 第一遍出完（或没取到）：交还给 LSP4IJ，再跑一遍高亮。 */
    fun finish(project: Project, file: VirtualFile) {
        val state = file.getUserData(STATE) ?: return
        if (state.done) return
        AppExecutorUtil.getAppScheduledExecutorService()
            .schedule({ handOver(project, file, state) }, HANDOVER_REHIGHLIGHT_MS, TimeUnit.MILLISECONDS)
    }

    private fun handOver(project: Project, file: VirtualFile, state: State) {
        synchronized(state) {
            if (state.done) return
            state.done = true
        }
        ApplicationManager.getApplication().invokeLater({
            if (!file.isValid || !FileEditorManager.getInstance(project).isFileOpen(file)) return@invokeLater
            val psi = runReadAction { PsiManager.getInstance(project).findFile(file) } ?: return@invokeLater
            // 让出期间 LSP4IJ 记下了「这个文件没有着色」，按文档版本缓存；丢掉它，下一遍才会真的去要
            runCatching { LSPFileSupport.getSupport(psi).semanticTokensSupport.cancel() }
                .onFailure { LOG.warn("交还语义着色给 LSP4IJ 失败", it) }
            trace("${file.name}: 着色交还 LSP4IJ，距打开 ${elapsedMs(state)}ms")
            DaemonCodeAnalyzer.getInstance(project).restart(psi)
        }, project.disposed)
    }

    /** 排查用：IDE 带 `-Demmylua.ls.logRequests=true` 时留最近 200 条，自动化测试经 [LuaHighlightProbe] 取。 */
    fun trace(message: String) {
        LOG.debug(message)
        if (System.getProperty("emmylua.ls.logRequests") == "true") {
            synchronized(traceLines) {
                traceLines.add("${java.time.Instant.now()} $message")
                if (traceLines.size > 200) traceLines.removeAt(0)
            }
        }
    }

    private val traceLines = ArrayList<String>()

    /** 排查用（见 [LuaHighlightProbe]）。 */
    fun traceText(): String = synchronized(traceLines) { traceLines.joinToString("\n") }

    private fun elapsedMs(state: State): Long = TimeUnit.NANOSECONDS.toMillis(System.nanoTime() - state.startedNanos)
}

/** 第一遍着色由插件直接取的那一会儿让出，其余和 LSP4IJ 的一样（见 [LuaFirstOpenTokens]）。 */
class EmmyLuaSemanticTokensFeature : LSPSemanticTokensFeature() {
    override fun isEnabled(file: PsiFile): Boolean = !LuaFirstOpenTokens.isPending(file.virtualFile) && super.isEnabled(file)
}

class LuaFirstOpenBeforeListener(private val project: Project) : FileEditorManagerListener.Before {
    override fun beforeFileOpened(source: FileEditorManager, file: VirtualFile) = LuaFirstOpenTokens.begin(project, file)
}

class LuaFirstOpenListener(private val project: Project) : FileEditorManagerListener {
    override fun fileOpened(source: FileEditorManager, file: VirtualFile) = LuaFirstOpenTokens.begin(project, file)
}

/** 刚打开的文件的第一遍语义着色：直接向 emmylua_ls 要，配色和 LSP4IJ 那条路一样走 [EmmyLuaSemanticTokensColors]。 */
class LuaFirstOpenHighlightVisitor : HighlightVisitor {
    private class Token(val end: Int, val key: TextAttributesKey)

    private var holder: HighlightInfoHolder? = null
    private var tokens: Array<Token?>? = null

    override fun suitableForFile(file: PsiFile): Boolean = file.language == LuaLanguage

    override fun analyze(file: PsiFile, updateWholeFile: Boolean, holder: HighlightInfoHolder, action: Runnable): Boolean {
        val vf = file.virtualFile
        if (vf == null || !LuaFirstOpenTokens.isPending(vf)) {
            if (vf != null) LuaFirstOpenTokens.trace("${vf.name}: 高亮（LSP4IJ 着色）")
            action.run()
            return true
        }
        // 这一遍被取消（有写操作要进来）时抛 ProcessCanceledException，不交还，下一遍再取：服务器直接回上次的结果
        try {
            this.tokens = fetch(file, vf)
            this.holder = holder
            action.run()
        } finally {
            this.holder = null
            this.tokens = null
        }
        LuaFirstOpenTokens.finish(file.project, vf)
        return true
    }

    override fun visit(element: PsiElement) {
        val tokens = tokens ?: return
        val holder = holder ?: return
        val start = element.textOffset
        if (start < 0) return
        val end = minOf(start + element.textLength, tokens.size)
        for (i in start until end) {
            val token = tokens[i] ?: continue
            tokens[i] = null
            if (token.end <= i) continue
            holder.add(
                HighlightInfo.newHighlightInfo(RainbowHighlighter.RAINBOW_ELEMENT)
                    .range(i, token.end)
                    .textAttributes(token.key)
                    .create()
            )
        }
    }

    override fun clone(): HighlightVisitor = LuaFirstOpenHighlightVisitor()

    private fun fetch(file: PsiFile, vf: VirtualFile): Array<Token?>? {
        val started = System.nanoTime()
        fun skip(reason: String): Array<Token?>? {
            LuaFirstOpenTokens.trace("${vf.name}: 第一遍着色交给 LSP4IJ（$reason）")
            return null
        }
        val item = LuaSelectionRangeHandler.runningServer(file.project) ?: return skip("服务器没在运行")
        val legend = item.clientFeatures.semanticTokensFeature.legend
            ?: item.serverCapabilities?.semanticTokensProvider?.legend
            ?: return skip("服务器没给着色图例")
        val server = item.server ?: return skip("没有服务器连接")
        val documents = FileDocumentManager.getInstance()
        val document = documents.getDocument(vf) ?: return skip("没有文档")
        // 索引里是磁盘上的内容：有没保存的改动时位置对不上，交给 LSP4IJ（它先把文档同步过去）
        if (documents.isDocumentUnsaved(document)) return skip("有未保存的改动")
        val stamp = document.modificationStamp
        val params = SemanticTokensParams(TextDocumentIdentifier(item.serverWrapper.toUriString(vf)))
        val result = LuaSelectionRangeHandler.await(server.textDocumentService.semanticTokensFull(params), LuaFirstOpenTokens.REQUEST_TIMEOUT_MS)
        val data = result?.data ?: return skip("服务器没回着色")
        if (document.modificationStamp != stamp) return skip("等的时候文档变了")
        val tokens = decode(data, legend, document, file)
        LuaFirstOpenTokens.trace("${vf.name}: 第一遍着色直连取到 ${data.size / 5} 个，用时 ${(System.nanoTime() - started) / 1_000_000}ms")
        return tokens
    }

    /** 按起始位置放进数组，访问到哪个元素出哪段（和 LSP4IJ 的做法一样，颜色随元素一起落到编辑器上）。 */
    private fun decode(data: List<Int>, legend: SemanticTokensLegend, document: Document, file: PsiFile): Array<Token?> {
        val length = document.textLength
        val out = arrayOfNulls<Token>(length)
        val types = legend.tokenTypes.orEmpty()
        val modifiers = legend.tokenModifiers.orEmpty()
        val colors = EmmyLuaSemanticTokensColors()
        var line = 0
        var prevLine = -1
        var offset = 0
        var i = 0
        while (i + 4 < data.size) {
            line += data[i]
            offset = if (line == prevLine) offset + data[i + 1] else LSPIJUtils.toOffset(Position(line, data[i + 1]), document)
            prevLine = line
            val end = offset + data[i + 2]
            val type = types.getOrNull(data[i + 3])
            val bits = data[i + 4]
            i += 5
            if (type == null || offset < 0 || offset >= end || end > length) continue
            val names = if (bits == 0) emptyList() else modifiers.filterIndexed { bit, _ -> bit < 32 && bits and (1 shl bit) != 0 }
            val key = colors.getTextAttributesKey(type, names, file) ?: continue
            out[offset] = Token(end, key)
        }
        return out
    }
}
