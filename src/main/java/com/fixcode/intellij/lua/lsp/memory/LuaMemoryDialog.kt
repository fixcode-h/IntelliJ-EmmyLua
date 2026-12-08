package com.fixcode.intellij.lua.lsp.memory

import com.fixcode.intellij.lua.lsp.EmmyLuaServer
import com.fixcode.intellij.lua.lsp.memory.LuaMemoryReport.Companion.formatBytes
import com.fixcode.intellij.lua.lsp.memory.LuaMemoryReport.Companion.percent
import com.intellij.openapi.application.ApplicationManager
import com.intellij.openapi.application.ModalityState
import com.intellij.openapi.diagnostic.logger
import com.intellij.openapi.fileChooser.FileChooserFactory
import com.intellij.openapi.fileChooser.FileSaverDescriptor
import com.intellij.openapi.project.Project
import com.intellij.openapi.ui.DialogWrapper
import com.intellij.openapi.ui.Messages
import com.intellij.openapi.vfs.LocalFileSystem
import com.intellij.ui.components.JBLabel
import com.intellij.ui.components.JBScrollPane
import com.intellij.ui.components.JBTabbedPane
import com.intellij.ui.table.JBTable
import com.intellij.util.ui.JBUI
import com.redhat.devtools.lsp4ij.LanguageServerManager
import org.eclipse.lsp4j.ExecuteCommandParams
import java.awt.BorderLayout
import java.awt.event.ActionEvent
import java.nio.charset.StandardCharsets
import java.nio.file.Files
import java.time.LocalDateTime
import java.time.format.DateTimeFormatter
import java.util.concurrent.TimeUnit
import javax.swing.AbstractAction
import javax.swing.Action
import javax.swing.JComponent
import javax.swing.JPanel
import javax.swing.SwingConstants
import javax.swing.table.DefaultTableCellRenderer
import javax.swing.table.DefaultTableModel

/**
 * 「EmmyLua 内存占用」窗口：向 emmylua_ls 要一份内存报告（[LuaMemoryReport]），分三页显示
 * 各部分、各工作区、占用最多的文件，可以刷新、导出成 CSV 或 JSON。请求在后台线程发，界面线程只填表。
 */
internal class LuaMemoryDialog(private val project: Project) : DialogWrapper(project, false) {
    private val summary = JBLabel("正在向 emmylua_ls 取数据…")
    private val sections = table("部分", "大小", "占进程", "数量", "说明")
    private val workspaces = table("范围", "目录", "文件数", "源码", "数据")
    private val files = table("文件", "源码", "数据", "数据/源码")
    private var report: LuaMemoryReport? = null

    private val exportAction = object : AbstractAction("导出…") {
        override fun actionPerformed(e: ActionEvent?) = export()
    }
    private val refreshAction = object : AbstractAction("刷新") {
        override fun actionPerformed(e: ActionEvent?) = refresh()
    }

    init {
        title = LuaMemoryWidget.TITLE
        isModal = false
        setCancelButtonText("关闭")
        exportAction.isEnabled = false
        init()
        refresh()
    }

    override fun getDimensionServiceKey(): String = "EmmyLua.MemoryDialog"

    override fun createActions(): Array<Action> = arrayOf(refreshAction, exportAction, cancelAction)

    override fun createCenterPanel(): JComponent {
        val tabs = JBTabbedPane()
        tabs.addTab("各部分", JBScrollPane(sections))
        tabs.addTab("各工作区", JBScrollPane(workspaces))
        tabs.addTab("占用最多的文件", JBScrollPane(files))
        return JPanel(BorderLayout(0, JBUI.scale(8))).apply {
            add(summary, BorderLayout.NORTH)
            add(tabs, BorderLayout.CENTER)
            preferredSize = JBUI.size(760, 460)
        }
    }

    private fun refresh() {
        refreshAction.isEnabled = false
        summary.text = "正在向 emmylua_ls 取数据…"
        ApplicationManager.getApplication().executeOnPooledThread {
            val result = runCatching { request() }
            ApplicationManager.getApplication().invokeLater({
                refreshAction.isEnabled = true
                val loaded = result.getOrNull()
                if (loaded == null) {
                    result.exceptionOrNull()?.let { LOG.info("取 emmylua_ls 内存报告失败", it) }
                    summary.text = "没有取到数据：emmylua_ls 没在运行、正忙，或者版本太旧（需要插件自带的 emmylua_ls）。"
                } else {
                    display(loaded)
                }
            }, ModalityState.any())
        }
    }

    /** 只问已经起来的服务器，不为了看内存去启动它。 */
    private fun request(): LuaMemoryReport? {
        val item = LanguageServerManager.getInstance(project).getLanguageServer(EmmyLuaServer.ID)
            .get(SERVER_TIMEOUT_SECONDS, TimeUnit.SECONDS) ?: return null
        val response = item.server.workspaceService
            .executeCommand(ExecuteCommandParams(LuaMemoryReport.COMMAND, emptyList()))
            .get(REPORT_TIMEOUT_SECONDS, TimeUnit.SECONDS)
        return LuaMemoryReport.parseResult(response)
            ?: error("emmylua_ls 的回包认不出：${response?.javaClass?.name}")
    }

    private fun display(loaded: LuaMemoryReport) {
        report = loaded
        exportAction.isEnabled = true
        summary.text = loaded.summary()
        fill(sections, loaded.sectionRows().map {
            arrayOf<Any>(
                it.title + if (it.estimated) "（估算）" else "",
                formatBytes(it.bytes),
                percent(loaded.share(it.bytes)) + "%",
                if (it.count > 0) it.count.toString() else "",
                it.note,
            )
        })
        fill(workspaces, loaded.workspaces.map {
            arrayOf<Any>(it.title, it.root, it.files.toString(), formatBytes(it.textBytes), formatBytes(it.bytes))
        })
        fill(files, loaded.topFiles.map {
            val ratio = if (it.textBytes > 0) percent(it.bytes.toDouble() / it.textBytes) + " 倍" else ""
            arrayOf<Any>(it.path, formatBytes(it.textBytes), formatBytes(it.bytes), ratio)
        })
    }

    private fun export() {
        val loaded = report ?: return
        val name = "emmylua-memory-" + LocalDateTime.now().format(DateTimeFormatter.ofPattern("yyyyMMdd-HHmmss"))
        val descriptor = FileSaverDescriptor("导出内存占用", "CSV 用表格软件打开；JSON 是 emmylua_ls 的原始数据", "csv", "json")
        val base = project.basePath?.let { LocalFileSystem.getInstance().findFileByPath(it) }
        val target = FileChooserFactory.getInstance().createSaveFileDialog(descriptor, project).save(base, "$name.csv") ?: return
        val path = target.file.toPath()
        val text = if (path.fileName.toString().endsWith(".json", ignoreCase = true)) loaded.toJson() else loaded.toCsv()
        runCatching { Files.write(path, text.toByteArray(StandardCharsets.UTF_8)) }
            .onFailure { Messages.showErrorDialog(project, "写不了 $path：${it.message}", "导出内存占用") }
    }

    private fun table(vararg columns: String): JBTable {
        val model = object : DefaultTableModel(arrayOf<Any>(*columns), 0) {
            override fun isCellEditable(row: Int, column: Int) = false
        }
        return JBTable(model).apply {
            setShowGrid(false)
            autoCreateRowSorter = false
            // 第一列是名字或路径，其余是数字：右对齐好比较
            val right = DefaultTableCellRenderer().apply { horizontalAlignment = SwingConstants.RIGHT }
            for (i in 1 until columnCount) {
                val name = getColumnName(i)
                if (name != "说明" && name != "目录") columnModel.getColumn(i).cellRenderer = right
            }
            columnModel.getColumn(0).preferredWidth = JBUI.scale(260)
        }
    }

    private fun fill(table: JBTable, rows: List<Array<Any>>) {
        val model = table.model as DefaultTableModel
        model.rowCount = 0
        rows.forEach { model.addRow(it) }
    }

    companion object {
        private val LOG = logger<LuaMemoryDialog>()
        private const val SERVER_TIMEOUT_SECONDS = 5L
        private const val REPORT_TIMEOUT_SECONDS = 60L
    }
}
