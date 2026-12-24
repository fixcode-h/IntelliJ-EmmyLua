package com.fixcode.intellij.lua.debugger.mcp

import com.fixcode.intellij.lua.debugger.mcp.http.McpPluginFile
import com.fixcode.intellij.lua.debugger.mcp.json.Json
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import java.nio.file.Files
import java.time.Instant

/** `~/.emmylua/mcp-plugin.json`：别的程序按这些字段名读，改名或改类型会让它们认不出装没装。 */
class McpPluginFileTest {
    @Test
    fun `写全约定的字段，再写整份换掉，写不进去只返回失败`() {
        val dir = Files.createTempDirectory("emmy-plugin-file")
        try {
            // 上级目录还没有：第一次装、从没起过服务的机器
            val path = dir.resolve(".emmylua").resolve("mcp-plugin.json")
            val file = McpPluginFile(path)
            assertTrue(file.write("2.6.38", 9330, "IntelliJ IDEA 2025.2", Instant.parse("2026-12-24T01:02:03.456789Z")).isSuccess)
            assertEquals(
                mapOf("v" to 1L, "version" to "2.6.38", "port" to 9330L, "ide" to "IntelliJ IDEA 2025.2", "at" to "2026-12-24T01:02:03.456Z"),
                Json.parseObject(Files.readString(path)),
            )

            assertTrue(file.write("2.6.39", 9400, "Rider 2025.2").isSuccess)
            val again = Json.parseObject(Files.readString(path))
            assertEquals("2.6.39", again["version"])
            assertEquals(9400L, again["port"])
            assertEquals("不留临时文件", listOf("mcp-plugin.json"), Files.list(path.parent).use { s -> s.map { it.fileName.toString() }.toList() })

            // 上级是个文件，建不了目录：不能抛出来打断起服务
            assertTrue(McpPluginFile(path.resolve("mcp-plugin.json")).write("1", 1, "x").isFailure)
        } finally {
            dir.toFile().deleteRecursively()
        }
    }
}
