package com.fixcode.intellij.lua.debugger.mcp.http

import com.fixcode.intellij.lua.debugger.mcp.json.Json
import java.nio.file.Files
import java.nio.file.Path

/**
 * 本机开着的几个 IDE（每个一份 EmmyLua MCP 服务）互相登记：`<dir>/<pid>.json` = `{pid, port, projects}`。
 *
 * 项目配置里写死的是默认端口（全组提交同一份），开第二个 IDE 时它的服务只能落在下一个端口；请求带着项目头打到默认端口那个 IDE，
 * 项目不在它那里时按这份登记转给开着这个项目的 IDE（[McpHttpHost]）。进程没了的登记顺手删掉。
 */
class McpInstances(
    private val dir: Path,
    private val pid: Long = ProcessHandle.current().pid(),
    /** 进程还在不在（单测换掉） */
    private val alive: (Long) -> Boolean = ::isAlive,
) {
    data class Instance(val pid: Long, val port: Int, val projects: List<String>)

    /** 写自己这份：端口或项目变了就调一次。 */
    fun publish(port: Int, projects: List<String>) {
        runCatching {
            Files.createDirectories(dir)
            val file = dir.resolve("$pid.json")
            val tmp = dir.resolve("$pid.json.tmp")
            Files.writeString(tmp, Json.write(linkedMapOf("pid" to pid, "port" to port, "projects" to projects)))
            Files.move(tmp, file, java.nio.file.StandardCopyOption.REPLACE_EXISTING)
        }
    }

    fun remove() {
        runCatching { Files.deleteIfExists(dir.resolve("$pid.json")) }
    }

    /** 别的（还活着的）实例。 */
    fun others(): List<Instance> {
        val files = runCatching { Files.list(dir).use { s -> s.filter { it.fileName.toString().endsWith(".json") }.toList() } }.getOrDefault(emptyList())
        return files.mapNotNull { f ->
            val m = runCatching { Json.parse(Files.readString(f)) as? Map<*, *> }.getOrNull() ?: return@mapNotNull null
            val p = (m["pid"] as? Number)?.toLong() ?: return@mapNotNull null
            if (p == pid) return@mapNotNull null
            if (!alive(p)) {
                runCatching { Files.deleteIfExists(f) }
                return@mapNotNull null
            }
            val port = (m["port"] as? Number)?.toInt() ?: return@mapNotNull null
            Instance(p, port, (m["projects"] as? List<*>).orEmpty().filterIsInstance<String>())
        }
    }

    /** 开着 [projectPath] 这个项目（同一目录、它的子目录或上级目录）的别的实例的端口；最贴近的优先。 */
    fun ownerOf(projectPath: String): Int? {
        val target = norm(projectPath) ?: return null
        return others().flatMap { inst -> inst.projects.mapNotNull { p -> norm(p)?.let { inst to it } } }
            .mapNotNull { (inst, p) -> matchScore(target, p)?.let { inst.port to it } }
            .maxByOrNull { it.second }?.first
    }

    companion object {
        /** 请求头里的项目目录（安装到项目时写进配置），按它选项目、转发给开着它的 IDE。 */
        const val PROJECT_HEADER = "X-EmmyLua-Project"

        private fun isAlive(pid: Long) = ProcessHandle.of(pid).map { it.isAlive }.orElse(false)

        private fun norm(p: String): Path? = runCatching { Path.of(p.trim()).toAbsolutePath().normalize() }.getOrNull()

        /** 同一目录最好，其次项目在给的目录里面（给的是 P4 根这类上级），再次给的目录在项目里面；对不上为 null。 */
        fun matchScore(target: Path, project: Path): Int? {
            val t = target.toString().replace('\\', '/').lowercase()
            val p = project.toString().replace('\\', '/').lowercase()
            return when {
                t == p -> 3_000
                t.startsWith("$p/") -> 2_000 + p.length
                p.startsWith("$t/") -> 1_000 - p.length.coerceAtMost(999)
                else -> null
            }
        }
    }
}
