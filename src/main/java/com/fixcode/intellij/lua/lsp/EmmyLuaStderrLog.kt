package com.fixcode.intellij.lua.lsp

import com.intellij.openapi.diagnostic.logger
import com.intellij.openapi.project.Project

/**
 * 把 emmylua_ls 的 stderr 抄进 idea.log。
 *
 * emmylua_ls 的日志写在它自己的文件里（`%LOCALAPPDATA%\emmylua_ls\logs`，每次启动清空），但 Rust 的 panic 只写 stderr，
 * LSP4IJ 只把 stderr 放进「语言服务器」窗口的控制台，idea.log 里看不到。处理请求时 panic，那个请求就再也不回
 * （emmylua_ls 0.25.1 的 `ServerContext.task` 是 `tokio::spawn`，任务崩了不发响应），表现为颜色、跳转等一直不出来，
 * 用户只能给 idea.log，所以 panic 必须进 idea.log。
 *
 * stderr 平时几乎没有输出；按行记，panic 那一行和随后的几行（位置、backtrace 提示）一定记，其余每个进程最多 [MAX_LINES] 行。
 */
internal class EmmyLuaStderrLog(private val project: Project) {
    /** 栈溢出时 emmylua_ls 先写的那行里的文件（[OVERFLOW_FILE]），紧跟着的「has overflowed its stack」一起报。 */
    private var overflowFile: String? = null

    private var lines = 0
    private var panicTail = 0

    @Synchronized
    fun append(text: String) {
        for (line in text.lineSequence()) {
            if (line.isBlank()) continue
            OVERFLOW_FILE.find(line)?.let { overflowFile = it.groupValues[1].trim() }
            if (line.contains("has overflowed its stack")) {
                EmmyLuaServerEvents.serverCrashed(project, "stack overflow", overflowFile)
                overflowFile = null
            }
            val panic = line.contains("panicked at") || line.contains("panicked while")
            if (panic) panicTail = PANIC_TAIL
            when {
                panic -> LOG.warn("emmylua_ls panic：$line")
                panicTail > 0 -> {
                    panicTail--
                    LOG.warn("emmylua_ls panic：$line")
                }
                lines < MAX_LINES -> {
                    lines++
                    LOG.info("emmylua_ls stderr：$line")
                }
            }
        }
    }

    companion object {
        private val LOG = logger<EmmyLuaStderrLog>()
        private const val MAX_LINES = 200
        private const val PANIC_TAIL = 5
        private val OVERFLOW_FILE = Regex("""stack overflow, last file on this thread: (.+)$""")
    }
}
