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
import java.net.URI
import java.net.http.HttpClient
import java.net.http.HttpRequest
import java.net.http.HttpResponse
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
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test

/**
 * 用真的 IntelliJ IDEA、真的插件包和插件自带的 emmylua_ls 走一遍用户每天用的路径。
 * 这些行为以前只能装包后手点（v2.6.31「所有函数跳不过去」就是这样漏出去的）。
 *
 * 一次启动里按顺序检查（每一步失败都会说明是哪一步）：
 * 1. 打开 UE 布局的项目（Content/Script，上层有 .uproject 和 UnLua 的 IntelliSense 声明）；
 * 2. 一个 Lua 文件都没打开时 Agent 经 MCP 查代码：服务器会自己启动；
 * 3. 语义着色：打开的文件上有 emmylua_ls 给的语义高亮；
 * 4. 折叠、扩选：折叠区和「扩展选区」的函数范围来自 emmylua_ls；
 * 5. 跳转：`Util.Add` 跳到 Common/Util.lua；`self:RemoveFromParent()` 跳到 UnLua 声明（库目录自动探测）；
 * 6. 格式化：整个文件格式化后表字段的 `=` 对齐（插件接管的 luafmt）；
 * 7. 改模块文件名：弹出「要不要改 require」，点「修改」后别的文件里的 require 跟着改；
 * 8. 类型层次、调用层次：窗口打开时向 emmylua_ls 要到子类、调用者；
 * 9. 掉线恢复：杀掉 emmylua_ls，几秒内插件自己拉起新进程，跳转、Agent 查代码照样能用；
 * 10. 改设置那样的重启：换成新进程，跳转、折叠照样能用；
 * 11. idea.log 里没有本插件的报错。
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
            applyVMOptionsPatch { addSystemProperty("emmylua.ls.logRequests", true) }
            PluginConfigurator(this)
                .installPluginFromPluginManager("com.redhat.devtools.lsp4ij", checkNotNull(System.getProperty("lsp4ij.version")))
                .installPluginFromPath(Path.of(checkNotNull(System.getProperty("path.to.build.plugin")) { "path.to.build.plugin is not set" }))
        }

        context.runIdeWithDriver().useDriverAndCloseIde {
            waitForIndicators(5.minutes)
            val ideProject = singleProject()

            step("agents can look up code before any Lua file is open") {
                val found = mcpTool("lua_code", """{"action":"search","query":"Add"}""")
                assertTrue("Util.lua" in found, "Util.Add not found: $found")
            }

            step("semantic highlighting") {
                openEditor(file(ideProject, "UI/MainMenu.lua"), ideProject)
                val keys = poll("emmylua_ls semantic highlighting on UI/MainMenu.lua", 3.minutes) {
                    semanticKeys(ideProject).takeIf { it.isNotEmpty() }
                }
                println("semantic highlight keys: $keys")
            }

            step("folding regions come from emmylua_ls") {
                poll("the body of M:Construct can be folded", 1.minutes) { foldedText(ideProject).firstOrNull { "RemoveFromParent" in it } }
            }

            step("extend selection stops at the whole function") {
                val seen = extendSelection(ideProject, "Util.Add(1, 2)", steps = 12)
                assertTrue(
                    seen.any { it.trim().startsWith("function M:Construct") && it.trim().endsWith("end") },
                    "the whole function was never selected:\n" + seen.joinToString("\n---\n"),
                )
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

            step("renaming a module offers to update the requires of it") {
                openEditor(file(ideProject, "UI/MainMenu.lua"), ideProject)
                renameModule(ideProject, "Common/Util.lua", "Helper.lua", "require(\"Common.Helper\")")
                renameModule(ideProject, "Common/Helper.lua", "Util.lua", "require(\"Common.Util\")")
            }

            step("type and call hierarchy come from emmylua_ls") {
                showHierarchy(ideProject, "TypeHierarchy", "UI_MainMenu", "typeHierarchy/subtypes")
                showHierarchy(ideProject, "CallHierarchy", "M:Construct", "callHierarchy/incomingCalls")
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
                val outline = mcpTool("lua_code", """{"action":"outline","path":"Common/Util.lua"}""")
                assertTrue("Add" in outline, "no outline after the restart: $outline")
            }

            step("a restart from the settings gives a new server") {
                val pids = emmyluaLsProcesses().map { it.pid() }.toSet()
                service<EmmyLuaClientRef>(ideProject).restart()
                poll("a new emmylua_ls process", 1.minutes) { emmyluaLsProcesses().firstOrNull { it.pid() !in pids } }
                poll("go to definition after the restart", 3.minutes) {
                    runCatching {
                        gotoDeclarationAt(ideProject, "UI/MainMenu.lua", "Util.Add(", "Util.".length)
                        expectEditor(ideProject, "Util.lua", "function Util.Add", timeout = 15.seconds)
                    }.getOrNull()
                }
                openEditor(file(ideProject, "UI/MainMenu.lua"), ideProject)
                poll("folding after the restart", 1.minutes) { foldedText(ideProject).firstOrNull { "RemoveFromParent" in it } }
                poll("the old process is gone", 1.minutes) { if (emmyluaLsProcesses().none { it.pid() in pids }) true else null }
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
                .installPluginFromPluginManager("com.redhat.devtools.lsp4ij", checkNotNull(System.getProperty("lsp4ij.version")))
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
            println("first open trace:\n" + utility(LuaHighlightProbeRef::class).firstOpenTrace())
        }
        emmyluaLsLogs().forEach { log ->
            println("emmylua_ls log ${log.fileName}:\n" + log.readLines().filter { ("lsp in" in it && "codeAction" !in it) || "lsp out" in it || "update queue" in it || "WARN" in it || "ERROR" in it }.joinToString("\n"))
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

    /** 改文件名，在弹出的通知里点「修改」，等到当前编辑器里出现 [expected]。 */
    private fun Driver.renameModule(project: Project, relativePath: String, newName: String, expected: String) {
        val module = cast(file(project, relativePath), VirtualFileRef::class)
        withContext(OnDispatcher.EDT, LockSemantics.WRITE_ACTION) { module.rename(null, newName) }
        poll("the offer to update require after renaming $relativePath", 1.minutes) {
            val offer = utility(ActionCenterRef::class).getNotifications(project)
                .firstOrNull { !it.isExpired() && "require" in it.getContent() } ?: return@poll null
            withContext(OnDispatcher.EDT) { utility(NotificationActionsRef::class).fire(offer, offer.getActions().first(), null) }
            true
        }
        poll("'$expected' after renaming $relativePath to $newName", 1.minutes) { if (expected in editorText(project)) true else null }
    }

    /** 光标放在 UI/MainMenu.lua 的 [anchor] 末尾，打开层次窗口，等 emmylua_ls 收到 [request]（窗口的树要用它）。 */
    private fun Driver.showHierarchy(project: Project, action: String, anchor: String, request: String) {
        openEditor(file(project, "UI/MainMenu.lua"), project)
        withContext(OnDispatcher.EDT, LockSemantics.READ_ACTION) {
            val editor = checkNotNull(service<FileEditorManagerRef>(project).getSelectedTextEditor())
            editor.getCaretModel().moveToOffset(editor.getDocument().getText().indexOf(anchor) + anchor.length)
        }
        invokeAction(action)
        poll("$request after $action", 1.minutes) {
            if (emmyluaLsLogs().any { log -> log.readLines().any { "lsp in" in it && request in it } }) true else null
        }
    }

    /** 当前编辑器里各折叠区盖住的文字。 */
    private fun Driver.foldedText(project: Project): List<String> = withContext(OnDispatcher.EDT, LockSemantics.READ_ACTION) {
        val editor = service<FileEditorManagerRef>(project).getSelectedTextEditor() ?: return@withContext emptyList()
        val text = editor.getDocument().getText()
        editor.getFoldingModel().getAllFoldRegions().map { text.substring(it.getStartOffset(), it.getEndOffset()) }
    }

    /** 光标放在 [anchor] 上，连着「扩展选区」，返回每一步选中的文字。 */
    private fun Driver.extendSelection(project: Project, anchor: String, steps: Int): List<String> {
        withContext(OnDispatcher.EDT, LockSemantics.READ_ACTION) {
            val editor = checkNotNull(service<FileEditorManagerRef>(project).getSelectedTextEditor())
            editor.getCaretModel().moveToOffset(editor.getDocument().getText().indexOf(anchor))
        }
        val seen = mutableListOf<String>()
        repeat(steps) {
            invokeAction("EditorSelectWord")
            withContext(OnDispatcher.EDT, LockSemantics.READ_ACTION) {
                service<FileEditorManagerRef>(project).getSelectedTextEditor()?.getSelectionModel()?.getSelectedText()
            }?.let { seen += it }
        }
        return seen
    }

    /** 像 Agent 那样经插件的 MCP 服务调一个工具，返回结果文字。 */
    private fun mcpTool(name: String, arguments: String): String {
        val http = HttpClient.newHttpClient()
        fun post(body: String, session: String?): HttpResponse<String> {
            val request = HttpRequest.newBuilder(URI("http://127.0.0.1:9330/mcp"))
                .timeout(java.time.Duration.ofMinutes(3))
                .header("Content-Type", "application/json")
                .header("Accept", "application/json, text/event-stream")
                .POST(HttpRequest.BodyPublishers.ofString(body))
            session?.let { request.header("Mcp-Session-Id", it) }
            return http.send(request.build(), HttpResponse.BodyHandlers.ofString())
        }
        // 服务在打开项目后异步起，头几次可能连不上
        val hello = poll("the MCP server", 1.minutes) {
            post(
                """{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"ide-tests","version":"1"}}}""",
                null,
            )
        }
        val session = hello.headers().firstValue("Mcp-Session-Id").orElse(null)
        val reply = post("""{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"$name","arguments":$arguments}}""", session).body()
        check("\"isError\":true" !in reply) { "$name $arguments failed: $reply" }
        return reply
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
    /**
     * 执行 [open] 后约每 30ms 取一次当前编辑器上的高亮（插件里的 LuaHighlightProbe，一次往返），内容变了才打一行：
     * 取样开始时距打开的毫秒数、取样用时、语义着色（LUA_ 开头的键）条数、其他配色键计数。
     */
    private fun Driver.highlightTimeline(project: Project, label: String, open: () -> Unit) {
        val probe = utility(LuaHighlightProbeRef::class)
        val start = System.nanoTime()
        val openedAt = System.currentTimeMillis()
        open()
        var last = ""
        val lines = mutableListOf<String>()
        while (System.nanoTime() - start < 10_000_000_000L) {
            val sampleStart = (System.nanoTime() - start) / 1_000_000
            val sample = runCatching { probe.summary() }.getOrElse { "error ${it.javaClass.simpleName}: ${it.message}" }
            val took = (System.nanoTime() - start) / 1_000_000 - sampleStart
            if (sample != last) {
                lines += "  +${sampleStart}ms (${took}ms) $sample"
                last = sample
            }
            Thread.sleep(30)
        }
        println("highlight timeline: $label (opened at ${java.time.Instant.ofEpochMilli(openedAt)})\n" + lines.joinToString("\n"))
    }

    private fun emmyluaLsProcesses(): List<ProcessHandle> = ProcessHandle.allProcesses()
        .filter { p -> p.info().command().map { Path.of(it).fileName.toString().startsWith("emmylua_ls") }.orElse(false) }
        .toList()

    private fun emmyluaLsLogs(): List<Path> {
        val dir = Path.of(System.getProperty("user.home"), ".local/share/emmylua_ls/logs")
        return if (dir.exists()) dir.walk().filter { it.isRegularFile() }.toList() else emptyList()
    }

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
    fun getFoldingModel(): FoldingModelRef
    fun getSelectionModel(): SelectionModelRef
}

@Remote("com.intellij.openapi.editor.FoldingModel")
interface FoldingModelRef {
    fun getAllFoldRegions(): Array<FoldRegionRef>
}

@Remote("com.intellij.openapi.editor.FoldRegion")
interface FoldRegionRef {
    fun getStartOffset(): Int
    fun getEndOffset(): Int
}

@Remote("com.intellij.openapi.editor.SelectionModel")
interface SelectionModelRef {
    fun getSelectedText(): String?
}

@Remote("com.fixcode.intellij.lua.lsp.EmmyLuaClient", plugin = "com.fixcode.emmylua.enhanced")
interface EmmyLuaClientRef {
    fun restart()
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
    fun rename(requestor: Any?, newName: String)
}

@Remote("com.intellij.notification.ActionCenter")
interface ActionCenterRef {
    fun getNotifications(project: Project?): List<NotificationRef>
}

@Remote("com.intellij.notification.Notification")
interface NotificationRef {
    fun getContent(): String
    fun getActions(): List<AnActionRef>
    fun isExpired(): Boolean
}

/** [NotificationRef] 的静态方法：像点通知里的按钮那样执行它的动作。 */
@Remote("com.intellij.notification.Notification")
interface NotificationActionsRef {
    fun fire(notification: NotificationRef, action: AnActionRef, context: DataContextRef?)
}

@Remote("com.intellij.openapi.actionSystem.AnAction")
interface AnActionRef

@Remote("com.intellij.openapi.actionSystem.DataContext")
interface DataContextRef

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

@Remote("com.fixcode.intellij.lua.lsp.LuaHighlightProbe", plugin = "com.fixcode.emmylua.enhanced")
interface LuaHighlightProbeRef {
    fun summary(): String
    fun firstOpenTrace(): String
}
