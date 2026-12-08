package com.fixcode.intellij.lua.lsp.memory

import com.google.gson.JsonParser
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** 回包的形状照 emmylua_ls 的 `emmy.memoryUsage` 实际发的（kong 上取的，删短了）。 */
class LuaMemoryReportTest {
    private val json = """
        {"files":1324,"textBytes":10453685,
         "process":{"committed":1073963008,"peakCommitted":1073963008,"peakResident":521347072,"resident":413184000},
         "sections":[
           {"id":"text","bytes":10453685,"count":1324},
           {"id":"syntaxTrees","bytes":3500000,"count":57,"estimated":true},
           {"id":"facts","bytes":77700000,"count":1324},
           {"id":"somethingNew","bytes":5,"count":1}],
         "workspaces":[
           {"kind":"main","root":"/ws/kong","files":1312,"textBytes":10327529,"bytes":150072394},
           {"kind":"std","files":12,"textBytes":126156,"bytes":1712701}],
         "topFiles":[{"path":"/ws/kong/spec/a,b.lua","textBytes":155607,"bytes":3697755}]}
    """.trimIndent()

    private fun report() = LuaMemoryReport.parse(JsonParser.parseString(json))!!

    @Test
    fun parsesServerReport() {
        val report = report()
        assertEquals(413184000L, report.resident)
        assertEquals(1324, report.files)
        assertEquals(4, report.sections.size)
        assertTrue(report.sections[1].estimated)
        assertEquals("标准库", report.workspaces[1].title)
        assertEquals("", report.workspaces[1].root)
        assertEquals(3697755L, report.topFiles[0].bytes)
    }

    /** LSP4J 把 executeCommand 的结果（声明成 Object）读成 Map，数字是 Double。 */
    @Test
    fun parsesTheMapLsp4jHandsBack() {
        val asLsp4jReadsIt = com.google.gson.Gson().fromJson(json, Any::class.java)
        assertTrue(asLsp4jReadsIt is Map<*, *>)
        val report = LuaMemoryReport.parseResult(asLsp4jReadsIt)!!
        assertEquals(413184000L, report.resident)
        assertEquals(1073963008L, report.committed)
        assertEquals(1324, report.files)
        assertEquals(3697755L, report.topFiles[0].bytes)
        assertNull(LuaMemoryReport.parseResult(null))
    }

    @Test
    fun rowsAreSortedAndEndWithUnaccounted() {
        val report = report()
        val rows = report.sectionRows()
        assertEquals(listOf("facts", "text", "syntaxTrees", "somethingNew", LuaMemoryReport.UNACCOUNTED), rows.map { it.id })
        assertEquals(report.resident - report.accounted, rows.last().bytes)
        assertEquals("事实表（声明）", rows[0].title)
        // 不认识的部分按 id 显示
        assertEquals("somethingNew", rows[3].title)
        assertEquals("未归类", rows.last().title)
    }

    @Test
    fun rejectsOtherShapes() {
        assertNull(LuaMemoryReport.parse(null))
        assertNull(LuaMemoryReport.parse(JsonParser.parseString("null")))
        assertNull(LuaMemoryReport.parse(JsonParser.parseString("{\"files\":1}")))
    }

    @Test
    fun formatsSizes() {
        assertEquals("512 B", LuaMemoryReport.formatBytes(512))
        assertEquals("2 KB", LuaMemoryReport.formatBytes(2048))
        assertEquals("394.0 MB", LuaMemoryReport.formatBytes(413184000))
        assertEquals("5.20 GB", LuaMemoryReport.formatBytes(5583457485))
    }

    @Test
    fun csvQuotesAndListsEveryTable() {
        val csv = report().toCsv()
        assertTrue(csv.startsWith("﻿进程占用(字节),413184000"))
        assertTrue(csv.contains("事实表（声明）,77700000,74.1,18.8,1324,"))
        assertTrue(csv.contains("语法树,3500000,3.3,0.8,57,只有正在分析的文件有，用完释放（估算）"))
        assertTrue(csv.contains("工作区,/ws/kong,1312,10327529,150072394,143.1"))
        assertTrue(csv.contains("\"/ws/kong/spec/a,b.lua\",155607,3697755,23.8"))
    }

    @Test
    fun jsonExportIsTheServerReport() {
        val exported = JsonParser.parseString(report().toJson())
        assertEquals(JsonParser.parseString(json), exported)
    }
}
