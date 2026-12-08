package com.fixcode.intellij.lua.lsp.memory

import com.google.gson.GsonBuilder
import com.google.gson.JsonElement
import com.google.gson.JsonObject
import java.util.Locale

/**
 * emmylua_ls 的内存报告（`workspace/executeCommand` 的 `emmy.memoryUsage`，见 emmylua_ls 的
 * `emmy_memory_usage.rs` 和 `semantic_db/memory.rs`）。这里只做解析、取名和导出，不依赖 IntelliJ。
 *
 * 各部分的大小是服务器实测的（复制一份数出分配了多少字节），语法树除外（按源码大小估算）。
 * 加起来比进程占用小：差的是分配器留着没还的空页、多处共享的数据、线程栈和程序本身，列成「未归类」。
 */
data class LuaMemoryReport(
    val resident: Long,
    val peakResident: Long,
    val committed: Long,
    val files: Int,
    val textBytes: Long,
    val sections: List<Section>,
    val workspaces: List<Workspace>,
    val topFiles: List<FileEntry>,
    /** 服务器的原始回包，导出 JSON 时原样写出。 */
    val raw: JsonObject,
) {
    data class Section(val id: String, val bytes: Long, val count: Int, val estimated: Boolean) {
        val title: String get() = SECTION_TITLES[id]?.first ?: id
        val note: String get() = SECTION_TITLES[id]?.second.orEmpty()
    }

    data class Workspace(val kind: String, val root: String, val files: Int, val textBytes: Long, val bytes: Long) {
        val title: String
            get() = when (kind) {
                "main" -> "工作区"
                "std" -> "标准库"
                "library" -> "库"
                else -> kind
            }
    }

    data class FileEntry(val path: String, val textBytes: Long, val bytes: Long)

    val accounted: Long get() = sections.sumOf { it.bytes }

    /** 进程占用里没归到任何一部分的。 */
    val unaccounted: Long get() = (resident - accounted).coerceAtLeast(0)

    /** 表格和 CSV 用的行：各部分按大小排，最后是「未归类」。 */
    fun sectionRows(): List<Section> =
        sections.sortedByDescending { it.bytes } + Section(UNACCOUNTED, unaccounted, 0, false)

    fun share(bytes: Long): Double = if (resident > 0) bytes * 100.0 / resident else 0.0

    fun summary(): String =
        "进程占用 ${formatBytes(resident)}（峰值 ${formatBytes(peakResident)}），" +
            "$files 个文件，源码 ${formatBytes(textBytes)}"

    fun toJson(): String = GsonBuilder().setPrettyPrinting().disableHtmlEscaping().create().toJson(raw)

    /** 三张表连着写：各部分、各工作区、占用最多的文件。带 BOM，Excel 直接打开不乱码。 */
    fun toCsv(): String = buildString {
        append('﻿')
        row("进程占用(字节)", resident, "峰值(字节)", peakResident, "已提交(字节)", committed)
        row("文件数", files, "源码(字节)", textBytes)
        appendLine()
        row("部分", "字节", "MB", "占进程%", "数量", "说明")
        for (s in sectionRows()) {
            row(s.title, s.bytes, megabytes(s.bytes), percent(share(s.bytes)), s.count, s.note + if (s.estimated) "（估算）" else "")
        }
        appendLine()
        row("范围", "目录", "文件数", "源码(字节)", "数据(字节)", "数据(MB)")
        for (w in workspaces) row(w.title, w.root, w.files, w.textBytes, w.bytes, megabytes(w.bytes))
        appendLine()
        row("文件", "源码(字节)", "数据(字节)", "数据/源码")
        for (f in topFiles) {
            row(f.path, f.textBytes, f.bytes, if (f.textBytes > 0) String.format(Locale.ROOT, "%.1f", f.bytes.toDouble() / f.textBytes) else "")
        }
    }

    private fun StringBuilder.row(vararg cells: Any) {
        cells.joinTo(this, ",") { csvCell(it.toString()) }
        append("\r\n")
    }

    companion object {
        const val COMMAND = "emmy.memoryUsage"
        const val UNACCOUNTED = "unaccounted"

        /** 部分 id → 显示名和一句说明。服务器加了新的部分时按 id 原样显示。 */
        private val SECTION_TITLES: Map<String, Pair<String, String>> = mapOf(
            "text" to ("源码文本" to "每个文件的内容"),
            "syntaxTrees" to ("语法树" to "只有正在分析的文件有，用完释放"),
            "flow" to ("流程图" to "只有正在分析的文件有，用完释放"),
            "facts" to ("事实表（声明）" to "每个文件的声明、成员、类型、函数签名"),
            "uses" to ("事实表（使用点）" to "每个名字和成员访问，用完释放"),
            "exports" to ("导出表" to "每个文件对外提供的全局、类型、成员"),
            "references" to ("引用表" to "每个文件引用了什么、依赖什么"),
            "memberIndex" to ("成员索引" to "全工作区：类型或表 → 成员"),
            "typeIndex" to ("类型索引" to "全工作区：类型名 → 定义"),
            "declIndex" to ("声明索引" to "全工作区：全局名 → 声明"),
            "moduleIndex" to ("模块索引" to "require 路径 → 文件"),
            "referenceIndex" to ("引用索引" to "全工作区：声明 → 引用位置"),
            "dependencyIndex" to ("依赖索引" to "改了什么要重新分析哪些文件"),
            UNACCOUNTED to ("未归类" to "分配器留着的空页、共享数据、线程栈、程序本身"),
        )

        /** 解析服务器回包；不是预期的形状时返回 null。 */
        /**
         * executeCommand 的结果在 LSP4J 里声明成 Object，Gson 把它读成 Map / List / Double，
         * 不是 JsonElement，先转回 JSON 树再解析。
         */
        fun parseResult(result: Any?): LuaMemoryReport? = when (result) {
            null -> null
            is JsonElement -> parse(result)
            else -> parse(com.google.gson.Gson().toJsonTree(result))
        }

        fun parse(json: JsonElement?): LuaMemoryReport? {
            val root = (json as? JsonObject) ?: return null
            val sections = root.array("sections").map {
                Section(it.string("id"), it.long("bytes"), it.long("count").toInt(), it.get("estimated")?.asBoolean == true)
            }
            if (sections.isEmpty()) return null
            val process = root.get("process") as? JsonObject
            return LuaMemoryReport(
                resident = process?.long("resident") ?: 0,
                peakResident = process?.long("peakResident") ?: 0,
                committed = process?.long("committed") ?: 0,
                files = root.long("files").toInt(),
                textBytes = root.long("textBytes"),
                sections = sections,
                workspaces = root.array("workspaces").map {
                    Workspace(it.string("kind"), it.string("root"), it.long("files").toInt(), it.long("textBytes"), it.long("bytes"))
                },
                topFiles = root.array("topFiles").map { FileEntry(it.string("path"), it.long("textBytes"), it.long("bytes")) },
                raw = root,
            )
        }

        fun formatBytes(bytes: Long): String = when {
            bytes >= 1L shl 30 -> String.format(Locale.ROOT, "%.2f GB", bytes / (1L shl 30).toDouble())
            bytes >= 1L shl 20 -> String.format(Locale.ROOT, "%.1f MB", bytes / (1L shl 20).toDouble())
            bytes >= 1L shl 10 -> String.format(Locale.ROOT, "%.0f KB", bytes / 1024.0)
            else -> "$bytes B"
        }

        fun percent(value: Double): String = String.format(Locale.ROOT, "%.1f", value)

        private fun megabytes(bytes: Long): String = String.format(Locale.ROOT, "%.1f", bytes / (1L shl 20).toDouble())

        private fun csvCell(text: String): String =
            if (text.any { it == ',' || it == '"' || it == '\n' || it == '\r' }) "\"" + text.replace("\"", "\"\"") + "\"" else text

        private fun JsonObject.array(name: String): List<JsonObject> =
            (get(name) as? com.google.gson.JsonArray)?.mapNotNull { it as? JsonObject }.orEmpty()

        private fun JsonObject.long(name: String): Long =
            get(name)?.takeIf { it.isJsonPrimitive }?.let { runCatching { it.asLong }.getOrNull() } ?: 0

        private fun JsonObject.string(name: String): String =
            get(name)?.takeIf { it.isJsonPrimitive }?.asString.orEmpty()
    }
}
