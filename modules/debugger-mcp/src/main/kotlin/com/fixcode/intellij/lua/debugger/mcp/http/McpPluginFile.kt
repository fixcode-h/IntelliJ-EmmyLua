package com.fixcode.intellij.lua.debugger.mcp.http

import com.fixcode.intellij.lua.debugger.mcp.install.McpInstaller
import com.fixcode.intellij.lua.debugger.mcp.json.Json
import java.nio.file.Path
import java.time.Instant
import java.time.temporal.ChronoUnit

/**
 * 「这台机器装过 EmmyLua」的记号（`~/.emmylua/mcp-plugin.json`），给别的程序看（Agent 面板据此显示装没装、把地址写进 Agent 配置）。
 *
 * [McpInstances] 的登记随 IDE 退出删掉，IDE 关着时分不清「没装」和「没开」，所以另写这一份，退出不删。
 * 字段只加不改：读它的程序不跟着插件一起升级。
 */
class McpPluginFile(private val file: Path) {
    /**
     * @param port 写进 Agent 配置的端口（设置里的那个），不是这次实际监听的：默认端口被另一个 IDE 占着时服务会先落在后面的端口，
     * 过后再搬回来，把临时端口留在这里会让别人写出连不上的配置。实际端口看 [McpInstances] 的登记。
     * @return 写失败时带着原因，由调用方记日志：这份只是给别人看的，不能影响服务。
     */
    fun write(version: String, port: Int, ide: String, at: Instant = Instant.now()): Result<Unit> = runCatching {
        val fields = linkedMapOf("v" to FORMAT, "version" to version, "port" to port, "ide" to ide, "at" to at.truncatedTo(ChronoUnit.MILLIS).toString())
        McpInstaller.writeAtomically(file, Json.write(fields))
    }

    companion object {
        /** 格式版本：只加字段时不用动。 */
        const val FORMAT = 1
    }
}
