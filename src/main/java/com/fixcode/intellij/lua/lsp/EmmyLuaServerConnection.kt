package com.fixcode.intellij.lua.lsp

import com.fixcode.intellij.lua.project.LuaSettings
import com.intellij.execution.configurations.GeneralCommandLine
import com.intellij.openapi.application.PathManager
import com.intellij.openapi.diagnostic.logger
import com.intellij.openapi.project.Project
import com.redhat.devtools.lsp4ij.server.CannotStartProcessException
import com.redhat.devtools.lsp4ij.server.OSProcessStreamConnectionProvider
import java.nio.charset.StandardCharsets
import java.nio.file.Files
import java.nio.file.Path

/**
 * 用 stdio 起 emmylua_ls。每次启动重新找可执行文件，改了设置重启服务器就生效。
 * LSP4IJ 每次启动都新建一个，所以一个实例对应一个进程。
 *
 * 进程不是 IDE 停的（崩溃、被任务管理器结束）时，记下退出码和原因，交给 [EmmyLuaServerRecovery] 自动重启
 * （见 docs/design/lsp-lifecycle.md）。
 */
class EmmyLuaServerConnection(private val project: Project) : OSProcessStreamConnectionProvider() {
    private val stderr = EmmyLuaStderrLog()
    private var startedAt = 0L

    /** 进程自己退出了（不是 IDE 停的）：LSP4IJ 随后的 stop() 只是收尾。 */
    @Volatile
    private var exitedOnItsOwn = false

    init {
        addLogErrorHandler { stderr.append(it) }
        // 先于 LSP4IJ 自己的回调注册（它在 start() 里才加），所以这里先看到退出
        addUnexpectedServerStopHandler { onUnexpectedExit() }
    }

    override fun start() {
        val located = EmmyLuaServerLocator.locate()
            ?: throw CannotStartProcessException(
                "找不到 emmylua_ls。请在「设置 → 语言和框架 → EmmyLua」里填写 emmylua_ls 的路径，或把它加进 PATH。"
            )
        val cmd = GeneralCommandLine(located.path.toString(), "--editor", "intellij")
            .withCharset(StandardCharsets.UTF_8)
        project.basePath?.let { cmd.withWorkDirectory(it) }
        writeConfigFile()?.let { cmd.withEnvironment(CONFIG_ENV, it.toString()) }
        // 建索引时的临时内存释放后马上还给系统（mimalloc 默认攒着），大工作区常驻内存少约 0.5GB，耗时几乎不变。
        if (System.getenv(PURGE_ENV) == null) cmd.withEnvironment(PURGE_ENV, "0")
        // 默认只诊断打开的文件；设置里勾了「诊断整个工作区」才整遍诊断
        cmd.withEnvironment(WORKSPACE_DIAGNOSTICS_ENV, if (LuaSettings.instance.diagnoseWorkspace) "1" else "0")
        // 排查用：IDE 带 -Demmylua.ls.logRequests=true 启动时，emmylua_ls 把每个请求的进出时间写进它的日志
        if (System.getProperty("emmylua.ls.logRequests") == "true") cmd.withEnvironment("EMMYLUA_LOG_REQUESTS", "1")
        commandLine = cmd
        LOG.info("emmylua_ls 启动：${located.path}（${project.name}）")
        startedAt = System.currentTimeMillis()
        EmmyLuaServerRecovery.getInstance(project).serverStarting()
        val client = EmmyLuaClient.getInstance(project)
        client.awaitOldProcess()
        super.start()
        getProcessHandler()?.process?.let(client::processStarted)
    }

    override fun stop() {
        if (!exitedOnItsOwn) LOG.info("emmylua_ls 停止：由 IDE 停止（${project.name}）")
        EmmyLuaServerEvents.getInstance(project).serverStopped()
        super.stop()
    }

    private fun onUnexpectedExit() {
        exitedOnItsOwn = true
        val code = runCatching { getProcessHandler()?.exitCode ?: getProcessHandler()?.process?.exitValue() }.getOrNull()
        val exit = ServerExit.classify(code, stderr.recentClue())
        val uptime = if (startedAt > 0) System.currentTimeMillis() - startedAt else 0L
        runCatching { EmmyLuaServerRecovery.getInstance(project).onUnexpectedExit(exit, uptime, stderr.tail()) }
            .onFailure { LOG.warn("处理 emmylua_ls 退出失败", it) }
    }

    /**
     * 同一份部分配置再写成文件、用环境变量 `EMMYLUALS_CONFIG` 交给 emmylua_ls：
     * `workspace/configuration` 只等 5 秒，IDE 刚启动忙的时候可能超时，库目录就丢了（UE 声明全都找不到）。
     * 这个文件在工作区 `.emmyrc.json` 之前合并，标量以用户文件为准，数组取并集，和配置请求的结果重复也没关系。
     */
    private fun writeConfigFile(): Path? = runCatching {
        val dir = Path.of(PathManager.getSystemPath(), "emmylua", "emmyrc")
        Files.createDirectories(dir)
        val name = (project.locationHash.ifEmpty { project.name }).replace(Regex("[^A-Za-z0-9._-]"), "_")
        val file = dir.resolve("$name.json")
        Files.writeString(file, EmmyLuaWorkspaceConfig.build(project).toString())
        file
    }.onFailure { LOG.warn("写 emmylua_ls 配置文件失败", it) }.getOrNull()

    companion object {
        const val CONFIG_ENV = "EMMYLUALS_CONFIG"
        private const val PURGE_ENV = "MIMALLOC_PURGE_DELAY"
        private const val WORKSPACE_DIAGNOSTICS_ENV = "EMMYLUA_WORKSPACE_DIAGNOSTICS"
        private val LOG = logger<EmmyLuaServerConnection>()
    }
}
