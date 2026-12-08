package com.fixcode.intellij.lua.lsp.memory

import com.fixcode.intellij.lua.lang.LuaIcons
import com.intellij.openapi.project.Project
import com.intellij.openapi.wm.StatusBar
import com.intellij.openapi.wm.StatusBarWidget
import com.intellij.openapi.wm.StatusBarWidgetFactory
import com.intellij.util.Consumer
import java.awt.event.MouseEvent
import javax.swing.Icon

/** 状态栏右下角的「EmmyLua 内存占用」按钮；不想要可以在状态栏的右键菜单里关掉。 */
class LuaMemoryWidgetFactory : StatusBarWidgetFactory {
    override fun getId(): String = LuaMemoryWidget.ID
    override fun getDisplayName(): String = LuaMemoryWidget.TITLE
    override fun isAvailable(project: Project): Boolean = true
    override fun createWidget(project: Project): StatusBarWidget = LuaMemoryWidget(project)
}

internal class LuaMemoryWidget(private val project: Project) : StatusBarWidget, StatusBarWidget.IconPresentation {
    override fun ID(): String = ID
    override fun install(statusBar: StatusBar) = Unit
    override fun dispose() = Unit
    override fun getPresentation(): StatusBarWidget.WidgetPresentation = this
    override fun getIcon(): Icon = LuaIcons.MEMORY
    override fun getTooltipText(): String = "$TITLE（点击查看 emmylua_ls 各部分占用）"
    override fun getClickConsumer(): Consumer<MouseEvent> = Consumer { LuaMemoryDialog(project).show() }

    companion object {
        const val ID = "EmmyLuaMemory"
        const val TITLE = "EmmyLua 内存占用"
    }
}
