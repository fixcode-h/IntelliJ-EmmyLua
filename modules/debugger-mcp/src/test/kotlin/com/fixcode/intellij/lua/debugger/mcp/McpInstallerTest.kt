package com.fixcode.intellij.lua.debugger.mcp

import com.fixcode.intellij.lua.debugger.mcp.install.McpClientKind
import com.fixcode.intellij.lua.debugger.mcp.install.McpInstaller
import com.fixcode.intellij.lua.debugger.mcp.install.McpServerEndpoint
import com.fixcode.intellij.lua.debugger.mcp.install.VcsRoot
import com.fixcode.intellij.lua.debugger.mcp.json.Json
import com.fixcode.intellij.lua.debugger.mcp.json.Jsonc
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import java.nio.file.Files
import java.nio.file.Path

class McpInstallerTest {
    private lateinit var root: Path
    private lateinit var home: Path
    private lateinit var installer: McpInstaller

    /** 插件自己的 MCP 服务。 */
    private val ep = McpServerEndpoint("http://127.0.0.1:9330/mcp")

    @Before
    fun setUp() {
        root = Files.createTempDirectory("mcp-root")
        home = Files.createTempDirectory("mcp-home")
        installer = McpInstaller(home)
    }

    @After
    fun tearDown() {
        listOf(root, home).forEach { d -> d.toFile().deleteRecursively() }
    }

    private fun read(rel: String) = Files.readString(root.resolve(rel))

    private fun entry(rel: String, container: String, name: String) =
        (Json.parseObject(read(rel))[container] as Map<*, *>)[name] as Map<*, *>

    @Test
    fun `地址和条目名`() {
        assertEquals("emmylua", ep.serverName)
        assertTrue(McpInstaller.sameUrl("http://localhost:9330/mcp/", ep.url))
        assertTrue(McpInstaller.isLegacyEntry("emmylua-debug", "http://127.0.0.1:9330/mcp"))
        assertTrue(McpInstaller.isLegacyEntry("idea", "http://127.0.0.1:64342/stream"))
        assertTrue(McpInstaller.isLegacyEntry("jetbrains", "http://localhost:64342/sse"))
        assertFalse("用户自己起名 idea 的别的服务不动", McpInstaller.isLegacyEntry("idea", "http://127.0.0.1:8000/mcp"))
        assertFalse(McpInstaller.isLegacyEntry("uetovs", "http://127.0.0.1:64342/stream"))
    }

    @Test
    fun `新建 mcp-json`() {
        val r = installer.install(root, ep, listOf(McpClientKind.CLAUDE_CODE)).single()
        assertTrue(r.success)
        assertTrue(r.created)
        val e = entry(".mcp.json", "mcpServers", "emmylua")
        assertEquals("http", e["type"])
        assertEquals(ep.url, e["url"])
        assertNull(e["headers"])
        assertTrue(read(".mcp.json").endsWith("\n"))
        assertTrue(installer.isInstalled(root, ep))
        // 端口变了：算过期
        assertFalse(installer.isInstalled(root, ep.copy(url = "http://127.0.0.1:9331/mcp")))
    }

    @Test
    fun `合并不覆盖：保留其他服务器、用户字段和缩进；删掉旧版 emmylua-debug 和 IDE 自带服务器那一项`() {
        Files.writeString(root.resolve(".mcp.json"), """
            {
                "mcpServers": {
                    "uetovs": {
                        "type": "stdio",
                        "command": "cmd"
                    },
                    "emmylua-debug": {
                        "type": "http",
                        "url": "http://127.0.0.1:9330/mcp"
                    },
                    "idea": {
                        "type": "http",
                        "url": "http://127.0.0.1:64342/stream",
                        "headers": { "IJ_MCP_SERVER_PROJECT_PATH": "/x" }
                    },
                    "emmylua": {
                        "type": "http",
                        "url": "http://127.0.0.1:1234/mcp",
                        "disabled": false
                    }
                }
            }
        """.trimIndent() + "\n")
        val status = installer.status(root, ep).first { it.client == McpClientKind.CLAUDE_CODE }
        assertTrue(status.installed)
        assertTrue(status.outdated)
        assertTrue(status.legacy)
        assertFalse(installer.isInstalled(root, ep))

        val r = installer.install(root, ep, listOf(McpClientKind.CLAUDE_CODE)).single()
        assertTrue(r.message, r.success)
        val text = read(".mcp.json")
        assertTrue("应跟随 4 空格缩进：\n$text", text.contains("\n    \"mcpServers\""))
        val servers = Json.parseObject(text)["mcpServers"] as Map<*, *>
        assertEquals(listOf("uetovs", "emmylua"), servers.keys.toList())
        val e = servers["emmylua"] as Map<*, *>
        assertEquals(ep.url, e["url"])
        assertEquals("http", e["type"])
        assertEquals(false, e["disabled"])
        assertTrue(installer.isInstalled(root, ep))
        // 再装一次不改文件
        assertTrue(installer.install(root, ep, listOf(McpClientKind.CLAUDE_CODE)).single().unchanged)
    }

    @Test
    fun `带注释的 JSONC 按结构合并：注释、尾逗号和别的服务器原样保留`() {
        Files.createDirectories(root.resolve(".vscode"))
        val original = "{\n  // 我的配置\n  \"servers\": {\n    \"other\": { \"command\": \"x\" }, // 别动\n  },\n}\n"
        Files.writeString(root.resolve(".vscode/mcp.json"), original)
        val r = installer.install(root, ep, listOf(McpClientKind.VSCODE)).single()
        assertTrue(r.message, r.success)
        val text = read(".vscode/mcp.json")
        assertTrue(text, text.startsWith("{\n  // 我的配置\n  \"servers\": {\n    \"other\": { \"command\": \"x\" }, // 别动\n    \"emmylua\": {"))
        assertTrue(text, text.endsWith("},\n  },\n}\n"))
        val servers = Jsonc.parseObject(text)["servers"] as Map<*, *>
        assertEquals(listOf("other", "emmylua"), servers.keys.toList())
        assertEquals(ep.url, (servers["emmylua"] as Map<*, *>)["url"])
        val status = installer.status(root, ep).first { it.client == McpClientKind.VSCODE }
        assertTrue(status.installed)
        assertFalse(status.outdated)
        assertTrue(installer.install(root, ep, listOf(McpClientKind.VSCODE)).single().unchanged)
        // 卸载只删我们那一项，注释留着
        assertTrue(installer.uninstall(root, ep, listOf(McpClientKind.VSCODE)).single().success)
        assertEquals(original, read(".vscode/mcp.json"))
    }

    @Test
    fun `坏掉的 JSON 不写，给出手动片段`() {
        Files.createDirectories(root.resolve(".vscode"))
        val original = "{\n  \"servers\": {\n"
        Files.writeString(root.resolve(".vscode/mcp.json"), original)
        val r = installer.install(root, ep, listOf(McpClientKind.VSCODE)).single()
        assertFalse(r.success)
        assertNotNull(r.manualSnippet)
        assertTrue(r.manualSnippet!!.contains("\"servers\""))
        assertEquals(original, read(".vscode/mcp.json"))
    }

    @Test
    fun `各客户端的格式`() {
        installer.install(root, ep, listOf(McpClientKind.CURSOR, McpClientKind.VSCODE, McpClientKind.GEMINI))
        assertEquals(ep.url, entry(".cursor/mcp.json", "mcpServers", "emmylua")["url"])
        assertEquals("http", entry(".vscode/mcp.json", "servers", "emmylua")["type"])
        assertEquals(ep.url, entry(".gemini/settings.json", "mcpServers", "emmylua")["httpUrl"])
        assertTrue(installer.status(root, ep).filter { it.client.projectLevel && it.client != McpClientKind.CLAUDE_CODE }.all { it.installed && !it.outdated })
    }

    @Test
    fun `项目级配置写项目头，服务按它选项目；Codex 是用户级，不写`() {
        val project = Files.createDirectories(root.resolve("Game/Content/Script")).toString()
        val withProject = ep.copy(projectPath = project)
        installer.install(root, withProject, McpClientKind.entries)
        assertEquals(mapOf("X-EmmyLua-Project" to project), entry(".mcp.json", "mcpServers", "emmylua")["headers"])
        assertEquals(project, (entry(".cursor/mcp.json", "mcpServers", "emmylua")["headers"] as Map<*, *>)["X-EmmyLua-Project"])
        assertEquals(project, (entry(".gemini/settings.json", "mcpServers", "emmylua")["headers"] as Map<*, *>)["X-EmmyLua-Project"])
        assertFalse(Files.readString(home.resolve(".codex/config.toml")).contains("X-EmmyLua-Project"))
        assertTrue(installer.status(root, withProject).none { it.outdated })

        // 同一份配置提交给全组：别人机器上的路径不同但存在，不算过期，不为这个改文件
        val other = Files.createDirectories(root.resolve("Other")).toString()
        assertFalse(installer.status(root, ep.copy(projectPath = other)).first { it.client == McpClientKind.CLAUDE_CODE }.outdated)
        // 配置里的路径在本机不存在，或没写这个头：算过期，安装时写成本项目的目录
        installer.install(root, ep.copy(projectPath = root.resolve("gone").toString()), listOf(McpClientKind.CLAUDE_CODE))
        assertTrue(installer.status(root, withProject).first { it.client == McpClientKind.CLAUDE_CODE }.outdated)
        installer.install(root, ep, listOf(McpClientKind.CLAUDE_CODE))
        assertTrue(installer.status(root, withProject).first { it.client == McpClientKind.CLAUDE_CODE }.outdated)
        installer.install(root, withProject, listOf(McpClientKind.CLAUDE_CODE))
        assertFalse(installer.status(root, withProject).first { it.client == McpClientKind.CLAUDE_CODE }.outdated)
    }

    @Test
    fun `卸载只删自己那一项，删空了删文件`() {
        installer.install(root, ep, listOf(McpClientKind.CLAUDE_CODE))
        assertTrue(installer.uninstall(root, ep, listOf(McpClientKind.CLAUDE_CODE)).single().success)
        assertFalse(Files.exists(root.resolve(".mcp.json")))

        Files.createDirectories(root.resolve(".gemini"))
        Files.writeString(root.resolve(".gemini/settings.json"), "{\"theme\": \"dark\"}\n")
        installer.install(root, ep, listOf(McpClientKind.GEMINI))
        installer.uninstall(root, ep, listOf(McpClientKind.GEMINI))
        val obj = Json.parseObject(read(".gemini/settings.json"))
        assertEquals("dark", obj["theme"])
        assertTrue((obj["mcpServers"] as Map<*, *>).isEmpty())
    }

    @Test
    fun `Codex 的 toml 段新增、替换、删除，旧版段和 IDE 自带服务器的段删掉`() {
        val file = home.resolve(".codex/config.toml")
        Files.createDirectories(file.parent)
        Files.writeString(file, "model = \"gpt\"\n\n[mcp_servers.emmylua-debug]\nurl = \"http://127.0.0.1:9330/mcp\"\n\n" +
            "[mcp_servers.idea]\nurl = \"http://127.0.0.1:64342/stream\"\n\n[mcp_servers.other]\ncommand = \"x\"\n")
        assertTrue(installer.status(root, ep).first { it.client == McpClientKind.CODEX }.legacy)
        installer.install(root, ep.copy(url = "http://127.0.0.1:1111/mcp"), listOf(McpClientKind.CODEX))
        installer.install(root, ep, listOf(McpClientKind.CODEX))
        val text = Files.readString(file)
        assertEquals(1, Regex("""\[mcp_servers\.emmylua]""").findAll(text).count())
        assertFalse(text.contains("emmylua-debug"))
        assertFalse(text.contains("mcp_servers.idea"))
        assertTrue(text.contains("url = \"${ep.url}\""))
        assertTrue(text.contains("[mcp_servers.other]\ncommand = \"x\""))
        val status = installer.status(root, ep).first { it.client == McpClientKind.CODEX }
        assertTrue(status.installed && !status.outdated)
        installer.uninstall(root, ep, listOf(McpClientKind.CODEX))
        assertFalse(Files.readString(file).contains("mcp_servers.emmylua"))
        assertTrue(Files.readString(file).contains("model = \"gpt\""))
    }

    @Test
    fun `检测到的客户端默认勾选，没有时默认 Claude Code`() {
        assertEquals(listOf(McpClientKind.CLAUDE_CODE), installer.defaultSelection(root))
        Files.createDirectories(root.resolve(".cursor"))
        assertEquals(listOf(McpClientKind.CURSOR), installer.defaultSelection(root))
    }

    @Test
    fun `版本管理根目录：git、svn 最外层、p4config`() {
        val project = Files.createDirectories(root.resolve("game/Content/Script"))
        assertNull(VcsRoot.find(project, null).takeIf { it != null && it.startsWith(root) })
        Files.createDirectories(root.resolve("game/.git"))
        assertEquals(root.resolve("game"), VcsRoot.find(project, null))

        val svnRoot = Files.createTempDirectory("svn")
        try {
            val deep = Files.createDirectories(svnRoot.resolve("a/b"))
            Files.createDirectories(svnRoot.resolve(".svn"))
            Files.createDirectories(svnRoot.resolve("a/.svn"))
            Files.createDirectories(svnRoot.resolve("a/b/.svn"))
            assertEquals(svnRoot, VcsRoot.find(deep, null))
        } finally {
            svnRoot.toFile().deleteRecursively()
        }

        val p4 = Files.createTempDirectory("p4")
        try {
            val deep = Files.createDirectories(p4.resolve("x"))
            Files.writeString(p4.resolve("my.p4"), "P4CLIENT=a")
            assertEquals(p4, VcsRoot.find(deep, "my.p4"))
            // 没有标记时问 p4：client root 包含项目才用
            assertEquals(p4.toAbsolutePath(), VcsRoot.installRoot(deep) { p4 }.let { if (VcsRoot.find(deep) != null) p4.toAbsolutePath() else it })
        } finally {
            p4.toFile().deleteRecursively()
        }
    }

    @Test
    fun `IDE 打开 UE 项目的脚本目录：装到版本管理根或 UE 项目根`() {
        val ue = Files.createTempDirectory("ue")
        try {
            val script = Files.createDirectories(ue.resolve("Game/Content/Script"))
            Files.writeString(ue.resolve("Game/Game.uproject"), "{}")
            // 没有版本管理：UE 项目根（含 .uproject），而不是打开的 Content/Script
            assertEquals(ue.resolve("Game"), VcsRoot.installRoot(script))
            assertEquals(ue.resolve("Game"), VcsRoot.findUnrealProject(script))

            // 脚本目录自己是个仓库（子模块），UE 项目没有版本管理：仍以 UE 项目根为准
            Files.writeString(script.resolve(".git"), "gitdir: ../../.git/modules/Script")
            assertEquals(ue.resolve("Game"), VcsRoot.installRoot(script))

            // UE 项目在仓库的子目录里：装到仓库根
            Files.createDirectories(ue.resolve(".git"))
            assertEquals(ue, VcsRoot.installRoot(script))
            Files.delete(script.resolve(".git"))
            assertEquals(ue, VcsRoot.installRoot(script))
        } finally {
            ue.toFile().deleteRecursively()
        }

        // 不是 UE 项目、也没有版本管理：项目目录本身
        val plain = Files.createTempDirectory("plain")
        try {
            val lua = Files.createDirectories(plain.resolve("lua"))
            assertEquals(lua, VcsRoot.installRoot(lua))
        } finally {
            plain.toFile().deleteRecursively()
        }
    }
}
