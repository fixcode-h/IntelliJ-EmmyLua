@file:OptIn(kotlin.io.path.ExperimentalPathApi::class)

package com.fixcode.intellij.lua.idetest

import com.intellij.driver.client.Driver
import com.intellij.driver.client.Remote
import com.intellij.driver.client.service
import com.intellij.driver.model.LockSemantics
import com.intellij.driver.model.OnDispatcher
import com.intellij.driver.sdk.Project
import com.intellij.driver.sdk.findFile
import com.intellij.driver.sdk.invokeAction
import com.intellij.driver.sdk.openEditor
import com.intellij.driver.sdk.singleProject
import com.intellij.driver.sdk.waitForIndicators
import com.intellij.ide.starter.driver.engine.runIdeWithDriver
import com.intellij.ide.starter.ide.IdeProductProvider
import com.intellij.ide.starter.models.TestCase
import com.intellij.ide.starter.plugins.PluginConfigurator
import com.intellij.ide.starter.project.LocalProjectInfo
import com.intellij.ide.starter.runner.Starter
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test
import java.nio.file.Files
import java.nio.file.Path
import kotlin.io.path.absolutePathString
import kotlin.io.path.copyToRecursively
import kotlin.io.path.createTempDirectory
import kotlin.io.path.exists
import kotlin.io.path.isRegularFile
import kotlin.io.path.readLines
import kotlin.io.path.walk
import kotlin.time.Duration
import kotlin.time.Duration.Companion.minutes
import kotlin.time.Duration.Companion.seconds

/**
 * 用真的 IntelliJ IDEA、真的插件包和插件自带的 emmylua_ls 走一遍用户每天用的路径。
 * 这些行为以前只能装包后手点（v2.6.31「所有函数跳不过去」就是这样漏出去的）。
 *
 * 一次启动里按顺序检查（每一步失败都会说明是哪一步）：
 * 1. 打开 UE 布局的项目（Content/Script，上层有 .uproject 和 UnLua 的 IntelliSense 声明），等 emmylua_ls 加载完；
 * 2. 语义着色：打开的文件上有 emmylua_ls 给的语义高亮；
 * 3. 跳转：`Util.Add` 跳到 Common/Util.lua；`self:RemoveFromParent()` 跳到 UnLua 声明（库目录自动探测）；
 * 4. 格式化：整个文件格式化后表字段的 `=` 对齐（插件接管的 luafmt）；
 * 5. 掉线恢复：杀掉 emmylua_ls，几秒内插件自己拉起新进程，跳转照样能用；
 * 6. idea.log 里没有本插件的报错。
 */
class EmmyLuaIdeTest {

    @Test
    fun dailyWorkflow() {
        val project = copyFixture()
        val script = project.resolve("Content/Script")
        val context = Starter.newContext(
            "emmylua-daily-workflow",
            TestCase(IdeProductProvider.IC, LocalProjectInfo(script))
                .withVersion(System.getProperty("ide.test.version", "2025.2")),
        ).apply {
            PluginConfigurator(this)
                .installPluginFromPluginManager("com.redhat.devtools.lsp4ij", System.getProperty("lsp4ij.version", "0.30.1"))
                .installPluginFromPath(Path.of(checkNotNull(System.getProperty("path.to.build.plugin")) { "path.to.build.plugin is not set" }))
        }

        context.runIdeWithDriver().useDriverAndCloseIde {
            waitForIndicators(5.minutes)
            val ideProject = singleProject()

            step("semantic highlighting") {
                openEditor(file(ideProject, "UI/MainMenu.lua"), ideProject)
                val keys = poll("emmylua_ls semantic highlighting on UI/MainMenu.lua", 3.minutes) {
                    semanticKeys(ideProject).takeIf { it.isNotEmpty() }
                }
                println("semantic highlight keys: $keys")
            }

            step("go to definition in the workspace") {
                gotoDeclarationAt(ideProject, "UI/MainMenu.lua", "Util.Add(", "Util.".length)
                expectEditor(ideProject, "Util.lua", "function Util.Add")
            }

            step("go to definition in the UnLua IntelliSense library") {
                gotoDeclarationAt(ideProject, "UI/MainMenu.lua", "self:RemoveFromParent", "self:".length)
                expectEditor(ideProject, "UE.lua", "function UUserWidget:RemoveFromParent")
            }

            step("formatting aligns table fields") {
                openEditor(file(ideProject, "Format/Table.lua"), ideProject)
                invokeAction("ReformatCode")
                val text = poll("Format/Table.lua reformatted", 1.minutes) {
                    editorText(ideProject).takeIf { "a    =" in it }
                }
                val columns = text.lines().filter { "=" in it && it.trimStart().first().isLetter() && !it.startsWith("local") }
                    .map { it.indexOf('=') }
                assertTrue(columns.size == 2 && columns.distinct().size == 1, "table fields not aligned:\n$text")
            }

            step("emmylua_ls is restarted after it dies") {
                val before = emmyluaLsProcesses()
                assertTrue(before.isNotEmpty(), "no emmylua_ls process found")
                before.forEach { it.destroyForcibly() }
                val pids = before.map { it.pid() }.toSet()
                poll("a new emmylua_ls process", 1.minutes) {
                    emmyluaLsProcesses().firstOrNull { it.pid() !in pids }
                }
                poll("go to definition after the restart", 3.minutes) {
                    runCatching {
                        gotoDeclarationAt(ideProject, "UI/MainMenu.lua", "Util.Add(", "Util.".length)
                        expectEditor(ideProject, "Util.lua", "function Util.Add", timeout = 15.seconds)
                    }.getOrNull()
                }
            }
        }

        // The starter keeps each run's IDE logs in a `log` folder under
        // out/ide-tests (the property for it moved between starter versions).
        val errors = pluginErrors(Path.of("out", "ide-tests").toAbsolutePath())
        assertTrue(errors.isEmpty(), "idea.log has errors from the plugin:\n" + errors.joinToString("\n"))
    }

    /**
     * 只记录、不判定：大一点的工作区（生成 3000 个 UnLua 风格的类文件）里打开、切换、重开文件时，
     * 编辑器上的语义高亮怎么一步步出来（用户 2026-12-18：点开文件先有色、再变灰、再有色，出得慢）。
     */
    @Test
    fun openFileHighlightTimeline() {
        val project = copyFixture()
        val script = project.resolve("Content/Script")
        generateWorkspace(script.resolve("Gen"), 3000)
        Files.writeString(script.resolve("Gen/BigSystem.lua"), bigSystemFile())
        val context = Starter.newContext(
            "emmylua-highlight-timeline",
            TestCase(IdeProductProvider.IC, LocalProjectInfo(script))
                .withVersion(System.getProperty("ide.test.version", "2025.2")),
        ).apply {
            applyVMOptionsPatch { addSystemProperty("emmylua.ls.logRequests", true) }
            PluginConfigurator(this)
                .installPluginFromPluginManager("com.redhat.devtools.lsp4ij", System.getProperty("lsp4ij.version", "0.30.1"))
                .installPluginFromPath(Path.of(checkNotNull(System.getProperty("path.to.build.plugin")) { "path.to.build.plugin is not set" }))
        }

        context.runIdeWithDriver().useDriverAndCloseIde {
            waitForIndicators(5.minutes)
            val ideProject = singleProject()
            // 先等 emmylua_ls 能给着色（工作区加载完）
            openEditor(file(ideProject, "UI/MainMenu.lua"), ideProject)
            poll("first semantic highlighting", 3.minutes) { semanticKeys(ideProject).takeIf { it.isNotEmpty() } }
            Thread.sleep(3000)
            highlightTimeline(ideProject, "open Gen/BigSystem.lua") { openEditor(file(ideProject, "Gen/BigSystem.lua"), ideProject) }
            highlightTimeline(ideProject, "open Gen/Mod3/F700.lua") { openEditor(file(ideProject, "Gen/Mod3/F700.lua"), ideProject) }
            highlightTimeline(ideProject, "switch back to Gen/BigSystem.lua") { openEditor(file(ideProject, "Gen/BigSystem.lua"), ideProject) }
            invokeAction("CloseAllEditors")
            Thread.sleep(2000)
            highlightTimeline(ideProject, "reopen Gen/BigSystem.lua") { openEditor(file(ideProject, "Gen/BigSystem.lua"), ideProject) }
            highlightTimeline(ideProject, "open Gen/Mod7/F1500.lua") { openEditor(file(ideProject, "Gen/Mod7/F1500.lua"), ideProject) }
        }
        val lsLogs = Path.of(System.getProperty("user.home"), ".local/share/emmylua_ls/logs")
        if (lsLogs.exists()) {
            lsLogs.walk().filter { it.isRegularFile() }.forEach { log ->
                println("emmylua_ls log ${log.fileName}:\n" + log.readLines().filter { "lsp in" in it || "lsp out" in it || "update queue" in it || "WARN" in it || "ERROR" in it }.takeLast(400).joinToString("\n"))
            }
        }
    }

    /** UnLua 风格的类文件：每个 25 个方法，互相 require、调用。 */
    private fun generateWorkspace(root: Path, count: Int) {
        val random = java.util.Random(1)
        for (i in 0 until count) {
            val dir = root.resolve("Mod${i / 200}")
            Files.createDirectories(dir)
            val deps = List(5) { random.nextInt(count) }
            val text = buildString {
                appendLine("---@class C$i")
                appendLine("---@field value number")
                appendLine("---@field name string")
                appendLine("---@field child C${deps[0]}|nil")
                appendLine("local C$i = UnLua.Class()")
                deps.forEach { appendLine("local M$it = require(\"Gen.Mod${it / 200}.F$it\")") }
                for (m in 0 until 25) {
                    appendLine("---@param a number")
                    appendLine("---@param b string")
                    appendLine("---@return number")
                    appendLine("function C$i:Method$m(a, b)")
                    appendLine("    local x = self.value + a")
                    appendLine("    if self.child then x = x + self.child:Method${m % 25}(a, b) end")
                    appendLine("    local o = M${deps[m % 5]}.New()")
                    appendLine("    for k, v in pairs(self) do x = x + #tostring(v) end")
                    appendLine("    return o:Method${(m + 1) % 25}(x, b .. self.name)")
                    appendLine("end")
                }
                appendLine("function C$i.New()")
                appendLine("    local o = setmetatable({}, { __index = C$i })")
                appendLine("    return o")
                appendLine("end")
                appendLine("return C$i")
            }
            Files.writeString(dir.resolve("F$i.lua"), text.replace("\n", "\r\n"))
        }
    }

    /** 和用户截图相近的大文件：一个系统类，80 个方法，互相 self: 调用、回调里再调。 */
    private fun bigSystemFile(): String = buildString {
        appendLine("---@class BigSystem")
        appendLine("local BigSystem = UnLua.Class()")
        appendLine("local Util = require(\"Common.Util\")")
        appendLine("local C1 = require(\"Gen.Mod0.F1\")")
        for (m in 0 until 80) {
            appendLine("--- method $m")
            appendLine("---@param Duration number")
            appendLine("function BigSystem:Step$m(Duration)")
            appendLine("    self.Value$m = Util.Add(Duration, $m)")
            appendLine("    if self.Value$m == nil then")
            appendLine("        _G.print(string.format(\"[BigSystem] Step$m %s\", self.Value$m))")
            appendLine("        self:Step${(m + 1) % 80}(Duration)")
            appendLine("        return")
            appendLine("    end")
            appendLine("    self:GetMediator():Play(self.Value$m, function (Seconds)")
            appendLine("        self:Step${(m + 2) % 80}(Seconds)")
            appendLine("    end, function ()")
            appendLine("        C1.New():Method${m % 25}(Duration, \"x\")")
            appendLine("    end)")
            appendLine("end")
            appendLine("")
        }
        appendLine("return BigSystem")
    }.replace("\n", "\r\n")

    private fun copyFixture(): Path {
        val fixture = Path.of(checkNotNull(System.getProperty("emmylua.fixture")) { "emmylua.fixture is not set" })
        val dir = createTempDirectory("emmylua-ide-test").resolve("ue-project")
        fixture.copyToRecursively(dir, followLinks = false, overwrite = true)
        return dir
    }

    private fun <T> step(name: String, block: () -> T): T {
        println("=== step: $name")
        return try {
            block()
        } catch (e: Throwable) {
            throw AssertionError("step failed: $name: ${e.message}", e)
        }
    }

    private fun <T : Any> poll(what: String, timeout: Duration, probe: () -> T?): T {
        val deadline = System.nanoTime() + timeout.inWholeNanoseconds
        var last: Throwable? = null
        while (System.nanoTime() < deadline) {
            try {
                probe()?.let { return it }
            } catch (e: Throwable) {
                last = e
            }
            Thread.sleep(500)
        }
        throw AssertionError("timed out after $timeout waiting for $what", last)
    }

    private fun Driver.file(project: Project, relativePath: String) =
        checkNotNull(findFile(relativePath, project)) { "file not found in the project: $relativePath" }

    private fun Driver.selectedEditor(project: Project): EditorRef? =
        withContext(OnDispatcher.EDT, LockSemantics.READ_ACTION) { service<FileEditorManagerRef>(project).getSelectedTextEditor() }

    private fun Driver.editorText(project: Project): String =
        withContext(OnDispatcher.EDT, LockSemantics.READ_ACTION) { service<FileEditorManagerRef>(project).getSelectedTextEditor()?.getDocument()?.getText().orEmpty() }

    /** 打开文件，把光标放在 [anchor] 之后第 [column] 个字符上，执行「转到声明」。 */
    private fun Driver.gotoDeclarationAt(project: Project, relativePath: String, anchor: String, column: Int) {
        openEditor(file(project, relativePath), project)
        withContext(OnDispatcher.EDT, LockSemantics.READ_ACTION) {
            val editor = checkNotNull(service<FileEditorManagerRef>(project).getSelectedTextEditor()) { "no editor for $relativePath" }
            val text = editor.getDocument().getText()
            val at = text.indexOf(anchor)
            check(at >= 0) { "'$anchor' not found in $relativePath" }
            editor.getCaretModel().moveToOffset(at + column)
        }
        invokeAction("GotoDeclaration")
    }

    /** 等到选中的编辑器是 [fileName]，并且光标所在行包含 [lineText]。 */
    private fun Driver.expectEditor(project: Project, fileName: String, lineText: String, timeout: Duration = 1.minutes) {
        poll("editor $fileName at '$lineText'", timeout) {
            withContext(OnDispatcher.EDT, LockSemantics.READ_ACTION) {
                val editor = service<FileEditorManagerRef>(project).getSelectedTextEditor() ?: return@withContext null
                if (editor.getVirtualFile().getName() != fileName) return@withContext null
                val document = editor.getDocument()
                val line = document.getLineNumber(editor.getCaretModel().getOffset())
                val text = document.getText().lines().getOrNull(line).orEmpty()
                if (lineText in text) true else null
            }
        }
    }

    /** 当前编辑器上 emmylua_ls 语义着色用到的配色键（插件把语义 token 映射到 LUA_ 开头的键）。 */
    private fun Driver.semanticKeys(project: Project): Set<String> = withContext(OnDispatcher.EDT, LockSemantics.READ_ACTION) {
        val document = service<FileEditorManagerRef>(project).getSelectedTextEditor()?.getDocument() ?: return@withContext emptySet()
        service<DaemonCodeAnalyzerRef>(project).getHighlights(document, null, project)
            .mapNotNull { runCatching { it.getHighlighter()?.getTextAttributesKey()?.getExternalName() }.getOrNull() }
            .filter { it.startsWith("LUA_") }
            .toSet()
    }

    /**
     * 执行 [open] 后每 50ms 取一次当前编辑器上的高亮，内容变了才打一行：
     * 毫秒数、语义着色（LUA_ 开头的键）条数、其他高亮按键计数、编辑器里正在跑的高亮是否结束。
     */
    private fun Driver.highlightTimeline(project: Project, label: String, open: () -> Unit) {
        val start = System.nanoTime()
        val openedAt = System.currentTimeMillis()
        open()
        var last = ""
        val lines = mutableListOf<String>()
        while (System.nanoTime() - start < 10_000_000_000L) {
            val sample = runCatching {
                withContext(OnDispatcher.EDT, LockSemantics.READ_ACTION) {
                    val editor = service<FileEditorManagerRef>(project).getSelectedTextEditor() ?: return@withContext "no editor"
                    val keys = service<DaemonCodeAnalyzerRef>(project).getHighlights(editor.getDocument(), null, project)
                        .map { runCatching { it.getHighlighter()?.getTextAttributesKey()?.getExternalName() }.getOrNull() ?: "-" }
                    val lua = keys.count { it.startsWith("LUA_") }
                    val other = keys.filterNot { it.startsWith("LUA_") }.groupingBy { it }.eachCount().toSortedMap()
                    "${editor.getVirtualFile().getName()} lua=$lua other=$other"
                }
            }.getOrElse { "error ${it.javaClass.simpleName}" }
            if (sample != last) {
                lines += "  +${(System.nanoTime() - start) / 1_000_000}ms $sample"
                last = sample
            }
            Thread.sleep(50)
        }
        println("highlight timeline: $label (opened at ${java.time.Instant.ofEpochMilli(openedAt)})\n" + lines.joinToString("\n"))
    }

    private fun emmyluaLsProcesses(): List<ProcessHandle> = ProcessHandle.allProcesses()
        .filter { p -> p.info().command().map { Path.of(it).fileName.toString().startsWith("emmylua_ls") }.orElse(false) }
        .toList()

    /** idea.log 里本插件（包名、emmylua_ls 通知以外的 ERROR）的报错。 */
    private fun pluginErrors(logsDir: Path): List<String> {
        if (!logsDir.exists()) return emptyList()
        return logsDir.walk().filter { it.isRegularFile() && it.parent.fileName.toString() == "log" && it.fileName.toString().startsWith("idea") && it.toString().endsWith(".log") }
            .flatMap { log -> log.readLines().filter { " ERROR " in it && ("com.fixcode" in it || "EmmyLua" in it) } }
            .toList()
    }
}

@Remote("com.intellij.openapi.fileEditor.FileEditorManager")
interface FileEditorManagerRef {
    fun getSelectedTextEditor(): EditorRef?
}

@Remote("com.intellij.openapi.editor.Editor")
interface EditorRef {
    fun getDocument(): DocumentRef
    fun getCaretModel(): CaretModelRef
    fun getVirtualFile(): VirtualFileRef
}

@Remote("com.intellij.openapi.editor.Document")
interface DocumentRef {
    fun getText(): String
    fun getLineNumber(offset: Int): Int
}

@Remote("com.intellij.openapi.editor.CaretModel")
interface CaretModelRef {
    fun moveToOffset(offset: Int)
    fun getOffset(): Int
}

@Remote("com.intellij.openapi.vfs.VirtualFile")
interface VirtualFileRef {
    fun getName(): String
}

@Remote(
    serviceInterface = "com.intellij.codeInsight.daemon.DaemonCodeAnalyzer",
    value = "com.intellij.codeInsight.daemon.impl.DaemonCodeAnalyzerImpl",
)
interface DaemonCodeAnalyzerRef {
    fun getHighlights(document: DocumentRef, severity: HighlightSeverityRef?, project: Project): List<HighlightInfoRef>
}

@Remote("com.intellij.lang.annotation.HighlightSeverity")
interface HighlightSeverityRef

@Remote("com.intellij.codeInsight.daemon.impl.HighlightInfo")
interface HighlightInfoRef {
    fun getHighlighter(): RangeHighlighterRef?
}

@Remote("com.intellij.openapi.editor.ex.RangeHighlighterEx")
interface RangeHighlighterRef {
    fun getTextAttributesKey(): TextAttributesKeyRef?
}

@Remote("com.intellij.openapi.editor.colors.TextAttributesKey")
interface TextAttributesKeyRef {
    fun getExternalName(): String
}
