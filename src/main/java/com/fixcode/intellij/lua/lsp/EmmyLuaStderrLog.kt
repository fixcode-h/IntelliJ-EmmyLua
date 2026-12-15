package com.fixcode.intellij.lua.lsp

import com.intellij.openapi.diagnostic.logger

/**
 * 把 emmylua_ls 的 stderr 抄进 idea.log，并留下判断退出原因的线索。
 *
 * emmylua_ls 的日志写在它自己的文件里（`%LOCALAPPDATA%\emmylua_ls\logs`，上一次的改名为 `*.prev.log`），
 * 但 Rust 的 panic、栈溢出、内存分配失败只写 stderr，LSP4IJ 只把 stderr 放进「语言服务器」窗口的控制台，
 * idea.log 里看不到。用户只能给 idea.log，所以这些必须进 idea.log。
 *
 * stderr 平时几乎没有输出；按行记，panic 那一行和随后的几行（位置、backtrace 提示）一定记，其余每个进程最多 [MAX_LINES] 行。
 * 最近的崩溃线索（[StderrClue]）和最后 [TAIL_LINES] 行留给进程退出时用（[EmmyLuaServerConnection]）。
 */
internal class EmmyLuaStderrLog(private val now: () -> Long = System::currentTimeMillis) {
    private var lines = 0
    private var panicTail = 0
    private var clue: StderrClue? = null
    private var clueAt = 0L
    private val tail = ArrayDeque<String>()

    @Synchronized
    fun append(text: String) {
        for (line in text.lineSequence()) {
            if (line.isBlank()) continue
            tail.addLast(line)
            while (tail.size > TAIL_LINES) tail.removeFirst()
            StderrClue.parse(line)?.let { found ->
                // 栈溢出先写文件、再写「has overflowed its stack」：后一行不带文件，别把文件冲掉
                val keepFile = found.file == null && clue?.kind == found.kind && now() - clueAt < CLUE_MS
                clue = if (keepFile) found.copy(file = clue?.file) else found
                clueAt = now()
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

    /** 退出前 [CLUE_MS] 内出现的崩溃线索；更早的（比如请求里被接住的 panic）和这次退出无关。 */
    @Synchronized
    fun recentClue(): StderrClue? = clue?.takeIf { now() - clueAt < CLUE_MS }

    @Synchronized
    fun tail(): List<String> = tail.toList()

    companion object {
        private val LOG = logger<EmmyLuaStderrLog>()
        private const val MAX_LINES = 200
        private const val PANIC_TAIL = 5
        private const val TAIL_LINES = 20
        private const val CLUE_MS = 5_000L
    }
}
