package com.fixcode.intellij.lua.lsp

import com.fixcode.intellij.lua.project.LuaLibraryRoots
import com.intellij.openapi.Disposable
import com.intellij.openapi.application.ApplicationManager
import com.intellij.openapi.components.Service
import com.intellij.openapi.components.service
import com.intellij.openapi.diagnostic.logger
import com.intellij.openapi.progress.ProcessCanceledException
import com.intellij.openapi.progress.ProgressManager
import com.intellij.openapi.project.Project
import com.intellij.psi.PsiFile
import com.redhat.devtools.lsp4ij.LanguageServerItem
import com.redhat.devtools.lsp4ij.LanguageServerManager
import com.redhat.devtools.lsp4ij.LanguageServersRegistry
import com.redhat.devtools.lsp4ij.LanguageServiceAccessor
import com.redhat.devtools.lsp4ij.ServerStatus
import com.redhat.devtools.lsp4ij.client.features.LSPClientFeatures
import java.util.concurrent.CancellationException
import java.util.concurrent.CompletableFuture
import java.util.concurrent.ExecutionException
import java.util.concurrent.Future
import java.util.concurrent.TimeUnit
import java.util.concurrent.TimeoutException
import java.util.function.Predicate

/**
 * 插件自己和 emmylua_ls 打交道的唯一入口，每个项目一个：取连接、发请求、查状态、起停。
 * LSP4IJ 自带的功能（补全、跳转、诊断……）不经过这里。
 *
 * LSP4IJ 只给异步的 `getLanguageServer`：每次都换线程，马上去取几乎总是没好，而且会把停着的服务器拉起来。
 * 所以服务器一起来就把连接存下（[current]，取它不等也不启动），停了马上断开，还没回的请求立刻失败（[ServerLink]）。
 */
@Service(Service.Level.PROJECT)
class EmmyLuaClient(private val project: Project) : Disposable {
    private val link = ServerLink<LanguageServerItem>()

    /** 正在运行的服务器；没起来、已经停了都是 null。 */
    val current: LanguageServerItem? get() = link.current

    /** LSP4IJ 报的状态变化（[EmmyLuaServerFactory.createClientFeatures]）。 */
    fun statusChanged(status: ServerStatus) {
        if (status == ServerStatus.started && !project.isDisposed) link.connect(lsp4ijServer()) else link.disconnect()
    }

    /** 等服务器起来，停着就让 LSP4IJ 拉起来；被禁用、起不来时给 null。 */
    fun connect(): CompletableFuture<LanguageServerItem?> =
        current?.let { CompletableFuture.completedFuture<LanguageServerItem?>(it) } ?: lsp4ijServer()

    /**
     * 同 [connect]，并且等到 [file] 已经交给服务器（LSP4IJ 发过 didOpen 和之前的改动）：
     * 要按编辑器里的内容回答的请求用它。刚打开的文件要等 LSP4IJ 写死的 500 毫秒。
     */
    fun connect(file: PsiFile): CompletableFuture<LanguageServerItem?> {
        val ours = Predicate<LSPClientFeatures> { it.serverDefinition.id == SERVER_ID }
        return LanguageServiceAccessor.getInstance(project).getLanguageServers(file, ours, ours).thenApply { it.firstOrNull() }
    }

    /** 在正在运行的服务器上发请求；没在运行、[request] 不发都是 null。服务器停了，返回的 future 以 [ServerStoppedException] 结束。 */
    fun <T> send(request: (LanguageServerItem) -> CompletableFuture<T>?): CompletableFuture<T>? = link.send(request)

    /**
     * 对编辑器里的 [file] 发请求并等结果，连同等文件交给服务器一共最多 [timeoutMs] 毫秒。
     * 服务器没在运行（不为它启动）、[request] 给 null（服务器不支持）、超时、出错都返回 null。
     */
    fun <T> ask(file: PsiFile, timeoutMs: Long, request: (LanguageServerItem) -> CompletableFuture<T>?): T? {
        if (current == null) return null
        val deadline = System.nanoTime() + TimeUnit.MILLISECONDS.toNanos(timeoutMs)
        await(connect(file), timeoutMs) ?: return null
        val sent = send(request) ?: return null
        return await(sent, TimeUnit.NANOSECONDS.toMillis(deadline - System.nanoTime()))
    }

    // ------------------------------------------------------------------ 状态和起停

    fun status(): ServerStatus? = runCatching { manager.getServerStatus(SERVER_ID) }.getOrNull()

    /** 启动失败太多次 LSP4IJ 会把它禁用，之后 [start] 不起作用。 */
    fun isEnabled(): Boolean = runCatching { definition()?.isEnabled(project) }.getOrNull() != false

    /**
     * 没在运行就拉起来，返回是不是真的去拉了；已经在运行、正在启动时不动（LSP4IJ 的 start 会把它们重启一遍）。
     * 没打开 Lua 文件也照样启动：LSP4IJ 默认这时什么都不做，Agent 查代码会一直等。
     */
    fun start(): Boolean = when (status()) {
        ServerStatus.started, ServerStatus.starting,
        ServerStatus.checking_installed, ServerStatus.installing, ServerStatus.installed -> false
        else -> runCatching { manager.start(SERVER_ID, LanguageServerManager.StartOptions().setForceStart(true)) }
            .onFailure { LOG.warn("启动 emmylua_ls 失败", it) }.isSuccess
    }

    /** 被 LSP4IJ 禁用后重新启用并启动。 */
    fun enable() {
        runCatching {
            definition()?.setEnabled(true, project)
            manager.start(SERVER_ID)
        }.onFailure { LOG.warn("重新启用 emmylua_ls 失败", it) }
    }

    /** 设置变了（库目录、Lua 版本、服务器路径）：重启让 emmylua_ls 重新读配置、重建索引。 */
    fun restart() {
        if (project.isDisposed) return
        EmmyLuaServerRecovery.getInstance(project).resetCrashCount()
        // LSP4IJ 的 start 对起过的服务器就是重启；先 stop 会把它禁用一下，打开的文件的折叠、内嵌提示都清掉再重来
        runCatching { manager.start(SERVER_ID) }.onFailure { LOG.warn("重启 emmylua_ls 失败", it) }
        // 库目录可能跟着变了：项目树「外部库」一起刷新（要碰磁盘和 VFS，放后台）
        ApplicationManager.getApplication().executeOnPooledThread { LuaLibraryRoots.getInstance(project).refresh() }
    }

    /** 上一个 emmylua_ls 进程：重启时 LSP4IJ 不等它退出就起新的。 */
    @Volatile
    private var process: Process? = null

    /** 新进程启动前等旧的退出（最多 [OLD_PROCESS_WAIT_MS]）：大工作区两份索引同时在，内存会翻倍。 */
    internal fun awaitOldProcess() {
        val old = process?.takeIf { it.isAlive } ?: return
        if (!old.waitFor(OLD_PROCESS_WAIT_MS, TimeUnit.MILLISECONDS)) LOG.info("旧的 emmylua_ls 还没退出，不等了（${project.name}）")
    }

    internal fun processStarted(started: Process) {
        process = started
    }

    override fun dispose() = link.disconnect()

    private val manager get() = LanguageServerManager.getInstance(project)

    private fun definition() = LanguageServersRegistry.getInstance().getServerDefinition(SERVER_ID)

    private fun lsp4ijServer(): CompletableFuture<LanguageServerItem?> = manager.getLanguageServer(SERVER_ID)

    companion object {
        /** 和 plugin.xml 里 `com.redhat.devtools.lsp4ij.server` 的 id 一致。 */
        const val SERVER_ID = "emmylua"

        private const val POLL_MS = 10L
        private const val OLD_PROCESS_WAIT_MS = 3_000L
        private val LOG = logger<EmmyLuaClient>()

        fun getInstance(project: Project): EmmyLuaClient = project.service()

        /** 等 [future] 最多 [timeoutMs] 毫秒，超时、出错返回 null 并撤销请求；所在的进度取消了马上抛出去。 */
        fun <T> await(future: Future<T>, timeoutMs: Long): T? {
            val deadline = System.nanoTime() + TimeUnit.MILLISECONDS.toNanos(timeoutMs)
            try {
                while (true) {
                    ProgressManager.checkCanceled()
                    try {
                        return future.get(POLL_MS, TimeUnit.MILLISECONDS)
                    } catch (_: TimeoutException) {
                        if (System.nanoTime() >= deadline) return null
                    }
                }
            } catch (e: ProcessCanceledException) {
                throw e
            } catch (_: ExecutionException) {
                return null
            } catch (_: CancellationException) {
                return null
            } catch (_: InterruptedException) {
                Thread.currentThread().interrupt()
                return null
            } finally {
                // LSP4J 的请求 future 被取消时会给服务器发 $/cancelRequest
                if (!future.isDone) future.cancel(true)
            }
        }
    }
}
