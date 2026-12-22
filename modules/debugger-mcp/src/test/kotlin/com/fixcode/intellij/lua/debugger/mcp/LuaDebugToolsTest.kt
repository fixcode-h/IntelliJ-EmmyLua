package com.fixcode.intellij.lua.debugger.mcp

import com.fixcode.intellij.lua.debugger.mcp.protocol.ControlDecision
import com.fixcode.intellij.lua.debugger.mcp.protocol.McpCallLog
import com.fixcode.intellij.lua.debugger.mcp.protocol.McpPermissionPolicy
import com.fixcode.intellij.lua.debugger.mcp.protocol.McpToolDispatcher
import com.fixcode.intellij.lua.debugger.mcp.tools.LuaDebugTools
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test

class LuaDebugToolsTest {
    private lateinit var backend: FakeBackend
    private lateinit var confirmer: FakeConfirmer
    private var backendAvailable = true
    private lateinit var client: McpTestClient

    private val S = LuaDebugTools.SESSION
    private val B = LuaDebugTools.BREAKPOINTS
    private val I = LuaDebugTools.INSPECT

    @Before
    fun setUp() {
        backend = FakeBackend()
        confirmer = FakeConfirmer()
        val policy = McpPermissionPolicy(confirmer)
        val tools = LuaDebugTools({ if (backendAvailable) backend else null }, policy).all()
        client = McpTestClient(McpToolDispatcher(tools, McpCallLog()))
    }

    @Test
    fun `三个工具，名字和 UEToVS 风格一致`() {
        val tools = client.tools()
        assertEquals(listOf(S, B, I), tools.map { it["name"] })
        for (t in tools) {
            val desc = t["description"] as String
            assertTrue(desc, "USE FIRST WHEN:" in desc && "INSTEAD OF:" in desc && "NOT FOR:" in desc)
            val titles = (t["_meta"] as Map<*, *>)["titles"] as Map<*, *>
            assertNotNull(titles["zh"]); assertNotNull(titles["en"])
            @Suppress("UNCHECKED_CAST")
            val props = ((t["inputSchema"] as Map<String, Any?>)["properties"] as Map<String, Any?>).keys
            props.forEach { assertTrue("参数应为 snake_case：$it", it.matches(Regex("[a-z][a-z0-9_]*"))) }
        }
    }

    @Test
    fun `未知参数直接报错并列出合法名字`() {
        val r = client.call(S, mapOf("action" to "status", "sessionId" to "x"))
        assertTrue(r.isError)
        assertEquals("invalid_argument", r.code)
        assertTrue(r["message"] as String, (r["message"] as String).contains("session_id"))
    }

    @Test
    fun `接受 IDE 工具通用的 projectPath（IDE 靠它定项目），不进 schema`() {
        val r = client.call(S, mapOf("action" to "configs", "projectPath" to "/work/Game"))
        assertNull(r.code)
        client.tools().forEach { t ->
            assertFalse(((t["inputSchema"] as Map<*, *>)["properties"] as Map<*, *>).containsKey("projectPath"))
        }
    }

    @Test
    fun `action 不合法时报错`() {
        val r = client.call(S, mapOf("action" to "fly"))
        assertEquals("invalid_argument", r.code)
    }

    @Test
    fun `没有引擎时 status 给提示，其他操作报 engine_unavailable`() {
        backendAvailable = false
        val status = client.call(S, mapOf("action" to "status"))
        assertFalse(status.isError)
        assertEquals("unavailable", status["engine"])
        assertEquals("engine_unavailable", client.call(B, mapOf("action" to "list")).code)
    }

    @Test
    fun `没有会话时 status 为空，wait 返回 idle`() {
        val status = client.call(S, mapOf("action" to "status"))
        assertEquals(0L, status["count"])
        assertEquals("idle", client.call(S, mapOf("action" to "wait", "timeout_ms" to 10))["event"])
    }

    @Test
    fun `首次控制要确认，本会话总是允许后不再问`() {
        backend.addSession()
        val first = client.call(B, mapOf("action" to "add", "file" to "/proj/Bag.lua", "line" to 10))
        assertFalse(first.raw, first.isError)
        assertEquals("1", first["id"])
        assertEquals(true, first["byAgent"])
        client.call(B, mapOf("action" to "add", "file" to "/proj/Bag.lua", "line" to 20))
        assertEquals(1, confirmer.asked.size)
    }

    @Test
    fun `按函数名下断点 和 file+line 二选一`() {
        backend.addSession()
        val r = client.call(B, mapOf("action" to "add", "function" to "UI.BagPanel:OnItemClick", "condition" to "index > 1"))
        assertFalse(r.raw, r.isError)
        assertEquals("UI.BagPanel:OnItemClick", r["function"])
        assertFalse(r.raw, "line" in r.json)
        val spec = backend.breakpoints.single()
        assertEquals("UI.BagPanel:OnItemClick", spec.function)
        assertEquals(0, spec.line)
        assertEquals("", spec.file)

        assertEquals("invalid_argument", client.call(B, mapOf("action" to "add", "function" to "M.add", "line" to 3)).code)
        assertEquals("invalid_argument", client.call(B, mapOf("action" to "add", "function" to "M.add(1)")).code)
        assertEquals("invalid_argument", client.call(B, mapOf("action" to "add")).code)
        // 函数断点可以限定文件
        val scoped = client.call(B, mapOf("action" to "add", "function" to "M.add", "file" to "/proj/M.lua"))
        assertEquals("/proj/M.lua", scoped["file"])

        val removed = client.call(B, mapOf("action" to "remove", "function" to "UI.BagPanel:OnItemClick"))
        assertEquals(1L, removed["removed"])
    }

    @Test
    fun `用户拒绝时返回 permission_denied 且不执行`() {
        backend.addSession()
        confirmer.control = ControlDecision.DENY
        val r = client.call(B, mapOf("action" to "add", "file" to "/proj/Bag.lua", "line" to 10))
        assertEquals("permission_denied", r.code)
        assertTrue(backend.breakpoints.isEmpty())
    }

    @Test
    fun `wait 遇到没看过的暂停马上返回，带位置、栈和局部变量`() {
        backend.addSession()
        backend.firePause(line = 10)
        val r = client.call(S, mapOf("action" to "wait", "timeout_ms" to 1000))
        assertEquals("break", r["event"])
        assertEquals("breakpoint", r["reason"])
        val loc = r["location"] as Map<*, *>
        assertEquals(10L, loc["line"])
        assertEquals("/proj/Bag.lua", loc["file"])
        assertEquals(3, (r["stack"] as List<*>).size)
        val locals = r["locals"] as List<*>
        assertEquals("index", (locals[0] as Map<*, *>)["n"])
        assertEquals(2L, (locals[1] as Map<*, *>)["more"])
        // 同一次暂停不会再返回第二次
        assertEquals("timeout", client.call(S, mapOf("action" to "wait", "timeout_ms" to 50))["event"])
    }

    @Test
    fun `wait 等到另一个线程触发的暂停`() {
        backend.addSession()
        Thread { Thread.sleep(50); backend.firePause(line = 42) }.start()
        val r = client.call(S, mapOf("action" to "wait", "timeout_ms" to 5000))
        assertEquals("break", r["event"])
        assertEquals(42L, (r["location"] as Map<*, *>)["line"])
    }

    @Test
    fun `step 执行后等到新位置`() {
        backend.addSession()
        backend.firePause(line = 10)
        client.call(S, mapOf("action" to "wait", "timeout_ms" to 100))
        backend.nextPauseLine = 11
        val r = client.call(S, mapOf("action" to "step", "kind" to "into"))
        assertFalse(r.raw, r.isError)
        assertEquals("step", r["action"])
        assertEquals("break", r["event"])
        assertEquals(11L, (r["location"] as Map<*, *>)["line"])
        assertTrue(backend.commands.contains("step into"))
    }

    @Test
    fun `step toLine 要求 file 和 line`() {
        backend.addSession()
        assertEquals("invalid_argument", client.call(S, mapOf("action" to "step", "kind" to "toLine")).code)
        val r = client.call(S, mapOf("action" to "step", "kind" to "toLine", "file" to "/proj/A.lua", "line" to 5))
        assertEquals("break", r["event"])
        assertTrue(backend.commands.contains("runToLine /proj/A.lua:5"))
    }

    @Test
    fun `continue 默认不等待`() {
        backend.addSession()
        backend.firePause()
        val r = client.call(S, mapOf("action" to "continue"))
        assertEquals("running", r["event"])
    }

    @Test
    fun `单步等不到时给 timeout 和下一步建议`() {
        backend.addSession()
        backend.firePause()
        backend.nextPauseLine = null
        val r = client.call(S, mapOf("action" to "step", "wait_ms" to 50))
        assertEquals("timeout", r["event"])
        assertNotNull(r["note"])
    }

    @Test
    fun `没停下时取栈报 not_paused`() {
        backend.addSession()
        assertEquals("not_paused", client.call(I, mapOf("action" to "stack")).code)
    }

    @Test
    fun `stack 分页信封`() {
        backend.addSession()
        backend.firePause()
        val r = client.call(I, mapOf("action" to "stack", "limit" to 2))
        assertEquals(2L, r["count"])
        assertEquals(true, r["hasMore"])
        assertEquals(2L, r["nextOffset"])
        assertEquals(3L, r["total"])
        assertNotNull(r["source"])
    }

    @Test
    fun `过期引用翻译成 stale_reference 并带恢复提示`() {
        backend.addSession()
        val p = backend.firePause()
        backend.stalePauseId = p.pauseId
        val r = client.call(I, mapOf("action" to "locals"))
        assertEquals("stale_reference", r.code)
        assertTrue((r["message"] as String).contains("action=wait"))
    }

    @Test
    fun `任意 Lua 求值默认关闭，value_path 可用`() {
        backend.addSession()
        backend.firePause()
        assertEquals("eval_forbidden", client.call(I, mapOf("action" to "eval", "expr" to "os.exit()", "mode" to "lua")).code)
        val ok = client.call(I, mapOf("action" to "eval", "exprs" to listOf("self.hp", "#items")))
        val results = ok["results"] as List<*>
        assertEquals(2, results.size)
        assertEquals("self.hp", (results[0] as Map<*, *>)["n"])
        assertTrue(backend.commands.contains("eval VALUE_PATH self.hp"))
    }

    @Test
    fun `打开任意 Lua 后要控制确认`() {
        backend.addSession()
        backend.firePause()
        confirmer.luaEval = true
        confirmer.control = ControlDecision.DENY
        assertEquals("permission_denied", client.call(I, mapOf("action" to "eval", "expr" to "x()", "mode" to "lua")).code)
        confirmer.control = ControlDecision.ALLOW_ONCE
        assertFalse(client.call(I, mapOf("action" to "eval", "expr" to "x()", "mode" to "lua")).isError)
    }

    @Test
    fun `set 改变量按控制确认，参数不对直接报错`() {
        backend.addSession()
        backend.firePause()
        assertEquals("invalid_argument", client.call(I, mapOf("action" to "set", "value" to "1")).code)
        assertEquals("invalid_argument", client.call(I, mapOf("action" to "set", "path" to "self.", "value" to "1")).code)
        confirmer.control = ControlDecision.DENY
        assertEquals("permission_denied", client.call(I, mapOf("action" to "set", "path" to "self.hp", "value" to "100")).code)
        confirmer.control = ControlDecision.ALLOW_ONCE
        val ok = client.call(I, mapOf("action" to "set", "path" to "self.hp", "value" to "100"))
        assertFalse(ok.isError)
        assertEquals("100", (ok["value"] as Map<*, *>)["v"])
        assertTrue(backend.commands.contains("set VALUE_PATH self.hp=100"))
        client.call(I, mapOf("action" to "set", "path" to "Debug", "value" to "true", "scope" to "globals"))
        assertTrue(backend.commands.contains("set VALUE_PATH Debug=true GLOBALS"))
    }

    @Test
    fun `值路径拆成父路径和最后一段`() {
        assertEquals(null to "hp", ValuePaths.splitLast("hp"))
        assertEquals("self" to "hp", ValuePaths.splitLast("self.hp"))
        assertEquals("self.items" to "[3]", ValuePaths.splitLast("self.items[3]"))
        assertEquals("cfg" to "[a.b]", ValuePaths.splitLast("cfg[\"a.b\"]"))
        assertEquals("a[\"x]\"]" to "y", ValuePaths.splitLast("a[\"x]\"].y"))
        assertEquals(null, ValuePaths.splitLast("self."))
        assertEquals(null, ValuePaths.splitLast("a[f()]"))
        assertEquals(null, ValuePaths.splitLast("#list"))
    }

    @Test
    fun `clear 默认只删 Agent 断点`() {
        backend.addSession()
        backend.breakpoints += BreakpointInfo("u1", BreakpointOrigin.IDE, "/proj/A.lua", 1, true)
        client.call(B, mapOf("action" to "add", "file" to "/proj/B.lua", "line" to 2))
        val r = client.call(B, mapOf("action" to "clear"))
        assertEquals(1L, r["removed"])
        assertEquals(listOf("u1"), backend.breakpoints.map { it.breakpointId })
    }

    @Test
    fun `list 只对 Agent 断点标 byAgent`() {
        backend.breakpoints += BreakpointInfo("u1", BreakpointOrigin.IDE, "/proj/A.lua", 1, true)
        val added = client.call(B, mapOf("action" to "add", "file" to "/proj/B.lua", "line" to 2, "capture" to listOf("self.hp"), "auto_continue" to true))
        // 没有会话：未生效并提示附加后下发
        assertNotNull(added["hint"])
        val r = client.call(B, mapOf("action" to "list"))
        val items = r["items"] as List<*>
        assertEquals(null, (items[0] as Map<*, *>)["byAgent"])
        val agent = items[1] as Map<*, *>
        assertEquals(true, agent["byAgent"])
        assertEquals(listOf("self.hp"), agent["capture"])
        assertEquals(false, r["hasMore"])
    }

    @Test
    fun `attach 每次都确认，拒绝时不附加`() {
        confirmer.launch = false
        assertEquals("permission_denied", client.call(S, mapOf("action" to "attach", "pid" to 100)).code)
        assertTrue(backend.commands.isEmpty())
        confirmer.launch = true
        val r = client.call(S, mapOf("action" to "attach", "pid" to 100))
        assertEquals("s-new", r["sessionId"])
    }

    @Test
    fun `configs 列出运行配置，launch 按名字以 Debug 启动并每次确认`() {
        backend.runConfigs += RunConfigInfo("UE Lua Attach", "Lua 附加", lua = true, canDebug = true, selected = true)
        backend.runConfigs += RunConfigInfo("Server", "Application", lua = false, canDebug = true)
        backend.runConfigs += RunConfigInfo("Docs", "Shell Script", lua = false, canDebug = false)
        val list = client.call(S, mapOf("action" to "configs"))
        assertEquals(3L, list["count"])
        @Suppress("UNCHECKED_CAST")
        val items = list["items"] as List<Map<String, Any?>>
        assertEquals(true, items[0]["lua"])
        assertEquals(true, items[2]["noDebug"])
        assertFalse(items[1].containsKey("lua")) // 默认值省略

        confirmer.launch = false
        assertEquals("permission_denied", client.call(S, mapOf("action" to "launch", "config" to "UE Lua Attach")).code)
        assertTrue(backend.commands.isEmpty())
        confirmer.launch = true
        val r = client.call(S, mapOf("action" to "launch", "config" to "lua attach")) // 部分匹配、不分大小写
        assertEquals("s-launch", r["sessionId"])
        assertEquals("launch UE Lua Attach debug=true", backend.commands.last())

        assertEquals("not_supported", client.call(S, mapOf("action" to "launch", "config" to "Docs")).code)
        assertEquals("target_not_found", client.call(S, mapOf("action" to "launch", "config" to "nope")).code)
        val other = client.call(S, mapOf("action" to "launch", "config" to "Server"))
        assertNull(other["sessionId"])
        assertNotNull(other["note"])
        assertEquals("invalid_argument", client.call(S, mapOf("action" to "launch")).code)
    }

    @Test
    fun `restart 换成新会话`() {
        backend.addSession("s1", "game.exe (1)")
        val r = client.call(S, mapOf("action" to "restart"))
        assertEquals("s1", r["restarted"])
        assertEquals("s1-r", r["sessionId"])
        assertEquals("restart s1", backend.commands.last())
    }

    @Test
    fun `设备附加失败时透传中文错误`() {
        val r = client.call(S, mapOf("action" to "attach", "device" to "emulator-5554", "package" to "com.foo"))
        assertEquals("attach_failed", r.code)
        assertEquals("设备未连接", r["message"])
    }

    @Test
    fun `多个会话时要求 session_id，只有一个停着的就用它`() {
        backend.addSession("s1", "a.exe (1)")
        backend.addSession("s2", "b.exe (2)")
        assertEquals("invalid_argument", client.call(I, mapOf("action" to "vms")).code)
        backend.firePause("s2")
        val r = client.call(I, mapOf("action" to "stack"))
        assertEquals("s2", r["sessionId"])
    }

    @Test
    fun `用户在 IDE 里继续时 wait 返回 resumed`() {
        backend.addSession()
        Thread { Thread.sleep(50); backend.fire(DebugEvent.Resumed("s1", null, byUser = true)) }.start()
        assertEquals("resumed", client.call(S, mapOf("action" to "wait", "timeout_ms" to 5000))["event"])
    }

    @Test
    fun `output 带 next 游标`() {
        backend.addSession()
        val r = client.call(I, mapOf("action" to "output"))
        assertEquals(1L, r["next"])
        assertEquals("hello", ((r["items"] as List<*>)[0] as Map<*, *>)["text"])
        assertEquals(0L, client.call(I, mapOf("action" to "output", "cursor" to 1))["count"])
    }

    @Test
    fun `output 不带游标时给最新的，不是会话刚开始的`() {
        backend.addSession()
        (2L..500L).forEach { backend.output += OutputEntry(it, it, "s1", OutputCategory.STDOUT, "line $it") }
        val r = client.call(I, mapOf("action" to "output"))
        assertEquals("line 500", ((r["items"] as List<*>).last() as Map<*, *>)["text"])
        assertEquals(500L, r["next"])
    }

    @Test
    fun `reload 按控制确认，模块名宽松，结果按 UE 进程给出`() {
        val r = client.call(S, mapOf("action" to "reload", "modules" to listOf("UI/BagPanel.lua", "Broken")))
        assertFalse(r.raw, r.isError)
        assertEquals(listOf("control:UE 里的 Lua（热重载）"), confirmer.asked.toList())
        assertEquals(listOf("UI.BagPanel", "Broken"), backend.reloads.single().modules)
        assertEquals(1L, r["reloaded"])
        assertEquals(1L, r["failed"])
        val target = (r["targets"] as List<*>).single() as Map<*, *>
        assertEquals("editor", target["kind"])
        val items = target["items"] as List<*>
        // 失败的排前面，成功的不写 error，失败的不写 ok
        assertEquals("Broken", (items[0] as Map<*, *>)["module"])
        assertFalse((items[0] as Map<*, *>).containsKey("ok"))
        assertEquals(true, (items[1] as Map<*, *>)["ok"])
        // 本次会话总是允许后不再问
        client.call(S, mapOf("action" to "reload", "changed" to true))
        assertEquals(1, confirmer.asked.size)
        assertTrue(backend.reloads[1].changed)
    }

    @Test
    fun `reload 参数校验`() {
        assertEquals("invalid_argument", client.call(S, mapOf("action" to "reload")).code)
        assertEquals("invalid_argument", client.call(S, mapOf("action" to "reload", "changed" to true, "modules" to "A")).code)
        assertEquals("invalid_argument", client.call(S, mapOf("action" to "reload", "modules" to listOf("a b"))).code)
        assertEquals("invalid_argument", client.call(S, mapOf("action" to "reload", "module" to "A")).code)
        assertTrue(backend.reloads.isEmpty())
        assertTrue("参数错不应弹确认", confirmer.asked.isEmpty())
    }

    @Test
    fun `reload 被拒绝时不执行，没有 UE 实例时报 target_not_found`() {
        confirmer.control = ControlDecision.DENY
        assertEquals("permission_denied", client.call(S, mapOf("action" to "reload", "files" to listOf("/proj/Content/Script/A.lua"))).code)
        assertTrue(backend.reloads.isEmpty())
        confirmer.control = ControlDecision.ALLOW_ONCE
        backend.ueRunning = false
        val r = client.call(S, mapOf("action" to "reload", "files" to listOf("/proj/Content/Script/A.lua")))
        assertEquals("target_not_found", r.code)
        assertTrue(r["message"] as String, (r["message"] as String).contains("UE"))
    }

    @Test
    fun `profile 不用确认 采样指定时长后返回按自身排序的函数表`() {
        backend.addSession()
        val r = client.call(I, mapOf("action" to "profile", "duration_ms" to 100, "limit" to 2))
        assertFalse(r.raw, r.isError)
        assertTrue(confirmer.asked.isEmpty()) // 只观察，不改游戏状态：按只读处理
        assertEquals(listOf("profile start 100", "profile stop"), backend.commands)
        assertEquals(100L, r["samples"])
        assertEquals("self", r["sort"])
        assertEquals(2L, r["count"])
        assertEquals(3L, r["total"])
        assertEquals(true, r["hasMore"])
        val items = r["items"] as List<*>
        val first = items[0] as Map<*, *>
        assertEquals("Bag:Refresh", first["fn"])
        assertEquals("/proj/Bag.lua", first["file"])
        assertEquals(20L, first["line"])
        assertEquals(70.0, (first["selfPct"] as Number).toDouble(), 0.01)
        val c = items[1] as Map<*, *>
        assertEquals("pairs", c["fn"])
        assertFalse("C 函数不给 file / line", c.containsKey("file") || c.containsKey("line"))
    }

    @Test
    fun `errors 不用确认 按位置聚合的错误 带计数和截短的栈 可按文件过滤`() {
        backend.addSession()
        val r = client.call(I, mapOf("action" to "errors"))
        assertFalse(r.raw, r.isError)
        assertTrue(confirmer.asked.isEmpty())
        assertEquals(2L, r["total"])
        val items = r["items"] as List<*>
        val first = items[0] as Map<*, *>
        assertEquals(300L, first["count"])
        assertEquals("/proj/Bag.lua", first["file"])
        assertEquals(2, (first["traceback"] as List<*>).size)
        assertFalse(first.containsKey("uncaught"))
        assertEquals(true, (items[1] as Map<*, *>)["uncaught"])
        val filtered = client.call(I, mapOf("action" to "errors", "filter" to "main.lua"))
        assertEquals(1L, filtered["count"])
        val paged = client.call(I, mapOf("action" to "errors", "limit" to 1))
        assertEquals(true, paged["hasMore"])
        assertEquals(1L, paged["nextOffset"])
        backend.errorItems = emptyList()
        assertTrue((client.call(I, mapOf("action" to "errors"))["note"] as String).contains("还没有"))
    }

    @Test
    fun `profile 按 total 排序 参数越界报错`() {
        backend.addSession()
        val r = client.call(I, mapOf("action" to "profile", "duration_ms" to 100, "sort" to "total"))
        assertEquals("tick", ((r["items"] as List<*>)[0] as Map<*, *>)["fn"])
        assertEquals("invalid_argument", client.call(I, mapOf("action" to "profile", "duration_ms" to 120000)).code)
        assertEquals("invalid_argument", client.call(I, mapOf("action" to "profile", "sort" to "fast")).code)
        assertEquals("no_vm", client.call(I, mapOf("action" to "profile", "vm" to "vm-9")).code)
    }

    @Test
    fun `profile 没有样本时说明原因 没有会话时报 no_session`() {
        assertEquals("no_session", client.call(I, mapOf("action" to "profile", "duration_ms" to 100)).code)
        backend.addSession()
        backend.profileSamples = 0
        backend.profileFunctions = emptyList()
        val r = client.call(I, mapOf("action" to "profile", "duration_ms" to 100))
        assertEquals(0L, r["count"])
        assertTrue(r["note"] as String, (r["note"] as String).contains("没有采到样本"))
    }
}
