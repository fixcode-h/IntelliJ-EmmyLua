package com.fixcode.intellij.lua.lsp

import com.fixcode.intellij.lua.lang.LuaFileType
import com.intellij.codeInsight.daemon.DaemonCodeAnalyzer
import com.intellij.openapi.Disposable
import com.intellij.openapi.application.ApplicationManager
import com.intellij.openapi.application.ReadAction
import com.intellij.openapi.components.Service
import com.intellij.openapi.components.service
import com.intellij.openapi.diagnostic.logger
import com.intellij.openapi.editor.Document
import com.intellij.openapi.editor.colors.TextAttributesKey
import com.intellij.openapi.editor.event.DocumentEvent
import com.intellij.openapi.editor.event.DocumentListener
import com.intellij.openapi.editor.impl.DocumentMarkupModel
import com.intellij.openapi.editor.markup.HighlighterLayer
import com.intellij.openapi.editor.markup.HighlighterTargetArea
import com.intellij.openapi.editor.markup.RangeHighlighter
import com.intellij.openapi.fileEditor.FileDocumentManager
import com.intellij.openapi.fileEditor.FileEditor
import com.intellij.openapi.fileEditor.FileEditorManager
import com.intellij.openapi.fileEditor.FileEditorManagerListener
import com.intellij.openapi.project.Project
import com.intellij.openapi.util.Disposer
import com.intellij.openapi.vfs.VirtualFile
import com.intellij.psi.PsiManager
import com.intellij.util.concurrency.AppExecutorUtil
import com.redhat.devtools.lsp4ij.LSPIJUtils
import com.redhat.devtools.lsp4ij.LanguageServerItem
import com.redhat.devtools.lsp4ij.LanguageServerManager
import com.redhat.devtools.lsp4ij.ServerStatus
import org.eclipse.lsp4j.Position
import org.eclipse.lsp4j.SemanticTokensLegend
import org.eclipse.lsp4j.SemanticTokensParams
import org.eclipse.lsp4j.TextDocumentIdentifier
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.TimeUnit

/**
 * 刚打开的 Lua 文件先由插件直接向 emmylua_ls 要一次语义着色、直接画到编辑器上，不等 IDE 的高亮流程。
 *
 * 正常那条路（IDE 的高亮 pass → LSP4IJ → emmylua_ls）打开文件后要 0.6–1.1 秒才出颜色，emmylua_ls 自己只用十几毫秒：
 * LSP4IJ 发完 didOpen 固定睡 500ms 才放行这个文件的任何请求（`DocumentContentSynchronizer.WAIT_AFTER_SENDING_DID_OPEN`，
 * 写死的常量），IDE 的高亮 pass 本身也要等几百毫秒才开始。文件和磁盘上一样时 emmylua_ls 的索引里已经有它，不用等 didOpen，
 * 所以文件一打开就在后台线程直接要着色，按 [EmmyLuaSemanticTokensColors] 配色加到文档的标记层上。
 *
 * 这层颜色只是垫底：LSP4IJ 那条路照常跑，它的高亮出来后（同样的位置、同样的颜色）这层就撤掉；文档一改也撤掉。
 * emmylua_ls 对没变的文件直接回上次的结果，LSP4IJ 后来那次请求不重算。
 */
@Service(Service.Level.PROJECT)
class LuaFirstOpenTokens(private val project: Project) : Disposable {
    private class Painted(val document: Document, val startedNanos: Long) {
        @Volatile var highlighters: List<RangeHighlighter> = emptyList()
        @Volatile var cancelled = false
        val listener = Disposer.newDisposable("LuaFirstOpenTokens")
    }

    private class Token(val start: Int, val end: Int, val key: TextAttributesKey)

    private val painted = ConcurrentHashMap<VirtualFile, Painted>()

    init {
        project.messageBus.connect(this).subscribe(
            DaemonCodeAnalyzer.DAEMON_EVENT_TOPIC,
            object : DaemonCodeAnalyzer.DaemonListener {
                override fun daemonFinished(fileEditors: Collection<FileEditor>) {
                    for (editor in fileEditors) {
                        val file = editor.file ?: continue
                        val state = painted[file] ?: continue
                        // 高亮 pass 跑完了：LSP4IJ 的着色已经在上面（它等 didOpen 后的 500ms，早于这个时间的 pass 还没带着色）
                        if (elapsedMs(state) >= HAND_OVER_AFTER_MS) clear(file, "LSP4IJ 的高亮已出")
                    }
                }
            },
        )
    }

    /** 文件正要打开 / 刚打开。 */
    fun opened(file: VirtualFile) {
        if (file.fileType != LuaFileType || project.isDisposed) return
        if (painted.containsKey(file)) return
        val documents = FileDocumentManager.getInstance()
        if (documents.isFileModified(file)) return trace("${file.name}: 打开时有未保存的改动，着色走 LSP4IJ")
        val document = ReadAction.compute<Document?, RuntimeException> { documents.getDocument(file) } ?: return
        val state = Painted(document, System.nanoTime())
        if (painted.putIfAbsent(file, state) != null) return
        Disposer.register(this, state.listener)
        document.addDocumentListener(object : DocumentListener {
            override fun documentChanged(event: DocumentEvent) = clear(file, "文档改了")
        }, state.listener)
        val stamp = document.modificationStamp
        AppExecutorUtil.getAppExecutorService().execute {
            runCatching { fetchAndPaint(file, state, stamp) }.onFailure { LOG.warn("直接取语义着色失败：${file.name}", it) }
        }
        // 没画上、或者高亮 pass 一直没来：到点清掉记录
        AppExecutorUtil.getAppScheduledExecutorService().schedule({ if (painted[file] === state) clear(file, "到时") }, EXPIRE_MS, TimeUnit.MILLISECONDS)
    }

    fun closed(file: VirtualFile) = clear(file, "文件关了")

    private fun fetchAndPaint(file: VirtualFile, state: Painted, stamp: Long) {
        fun skip(reason: String) {
            trace("${file.name}: 没有直连着色（$reason）")
            clear(file, reason)
        }
        val item = runningServer() ?: return skip("服务器没在运行")
        val legend = item.clientFeatures.semanticTokensFeature.legend
            ?: item.serverCapabilities?.semanticTokensProvider?.legend
            ?: return skip("服务器没给着色图例")
        val server = item.server ?: return skip("没有服务器连接")
        val params = SemanticTokensParams(TextDocumentIdentifier(item.serverWrapper.toUriString(file)))
        val future = server.textDocumentService.semanticTokensFull(params)
        val data = try {
            future.get(REQUEST_TIMEOUT_MS, TimeUnit.MILLISECONDS)?.data
        } catch (e: Exception) {
            future.cancel(true)
            return skip("服务器没回：${e.javaClass.simpleName}")
        } ?: return skip("服务器没给着色")
        val document = state.document
        val tokens = ReadAction.compute<List<Token>?, RuntimeException> {
            if (state.cancelled || document.modificationStamp != stamp) return@compute null
            val psi = PsiManager.getInstance(project).findFile(file) ?: return@compute null
            decode(data, legend, document) { type, modifiers -> COLORS.getTextAttributesKey(type, modifiers, psi) }
        } ?: return skip("等的时候文档变了")
        ApplicationManager.getApplication().invokeLater({
            if (state.cancelled || painted[file] !== state || document.modificationStamp != stamp) return@invokeLater
            if (!FileEditorManager.getInstance(project).isFileOpen(file)) return@invokeLater clear(file, "文件关了")
            val markup = DocumentMarkupModel.forDocument(document, project, true)
            val length = document.textLength
            state.highlighters = tokens.filter { it.end <= length }.map {
                markup.addRangeHighlighter(it.key, it.start, it.end, HighlighterLayer.ADDITIONAL_SYNTAX, HighlighterTargetArea.EXACT_RANGE)
            }
            trace("${file.name}: 直连着色画上 ${state.highlighters.size} 处，距打开 ${elapsedMs(state)}ms")
        }, project.disposed)
    }

    private fun clear(file: VirtualFile, reason: String) {
        val state = painted.remove(file) ?: return
        state.cancelled = true
        Disposer.dispose(state.listener)
        ApplicationManager.getApplication().invokeLater({
            val highlighters = state.highlighters
            if (highlighters.isEmpty()) return@invokeLater
            state.highlighters = emptyList()
            val markup = DocumentMarkupModel.forDocument(state.document, project, false) ?: return@invokeLater
            highlighters.forEach { if (it.isValid) markup.removeHighlighter(it) }
            trace("${file.name}: 撤掉直连着色（$reason），距打开 ${elapsedMs(state)}ms")
        }, project.disposed)
    }

    /** 已经起来的服务器；`getLanguageServer` 是异步的，稍等一下它的结果。 */
    private fun runningServer(): LanguageServerItem? {
        val item = runCatching {
            LanguageServerManager.getInstance(project).getLanguageServer(EmmyLuaServer.ID).get(SERVER_WAIT_MS, TimeUnit.MILLISECONDS)
        }.getOrNull() ?: return null
        return item.takeIf { runCatching { it.serverWrapper.serverStatus }.getOrNull() == ServerStatus.started }
    }

    private fun decode(
        data: List<Int>,
        legend: SemanticTokensLegend,
        document: Document,
        color: (String, List<String>) -> TextAttributesKey?,
    ): List<Token> {
        val length = document.textLength
        val types = legend.tokenTypes.orEmpty()
        val modifiers = legend.tokenModifiers.orEmpty()
        val out = ArrayList<Token>(data.size / 5)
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
            val names = if (bits == 0) emptyList() else modifiers.filterIndexed { bit, _ -> bit < 32 && (bits and (1 shl bit)) != 0 }
            val key = color(type, names) ?: continue
            out.add(Token(offset, end, key))
        }
        return out
    }

    override fun dispose() {
        painted.clear()
    }

    private fun elapsedMs(state: Painted): Long = TimeUnit.NANOSECONDS.toMillis(System.nanoTime() - state.startedNanos)

    companion object {
        private val LOG = logger<LuaFirstOpenTokens>()
        private val COLORS = EmmyLuaSemanticTokensColors()

        /** 直接要着色最多等这么久。 */
        private const val REQUEST_TIMEOUT_MS = 1500L

        private const val SERVER_WAIT_MS = 300L

        /** 这之后跑完的高亮 pass 已经带着 LSP4IJ 的着色（它在 didOpen 后等 500ms）。 */
        private const val HAND_OVER_AFTER_MS = 1500L

        /** 高亮 pass 一直没来（文件在后台标签页）也撤掉。 */
        private const val EXPIRE_MS = 30_000L

        fun getInstance(project: Project): LuaFirstOpenTokens = project.service()

        private val traceLines = ArrayList<String>()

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

        fun traceText(): String = synchronized(traceLines) { traceLines.joinToString("\n") }
    }
}

class LuaFirstOpenBeforeListener(private val project: Project) : FileEditorManagerListener.Before {
    override fun beforeFileOpened(source: FileEditorManager, file: VirtualFile) = LuaFirstOpenTokens.getInstance(project).opened(file)
}

class LuaFirstOpenListener(private val project: Project) : FileEditorManagerListener {
    override fun fileOpened(source: FileEditorManager, file: VirtualFile) = LuaFirstOpenTokens.getInstance(project).opened(file)

    override fun fileClosed(source: FileEditorManager, file: VirtualFile) = LuaFirstOpenTokens.getInstance(project).closed(file)
}
