package com.fixcode.intellij.lua.lsp

/**
 * emmylua_ls 进程为什么退出：由退出码和退出前 stderr 里的最后一条崩溃线索推断。
 * 纯逻辑，不依赖 IntelliJ，单测在 `ServerExitTest`。设计见 docs/design/lsp-lifecycle.md 第 1 节。
 */
data class ServerExit(val code: Int?, val kind: Kind, val file: String? = null) {
    enum class Kind(val label: String, val crash: Boolean) {
        NORMAL("正常退出", false),
        KILLED("被结束（任务管理器、杀毒软件或其他程序）", false),
        STACK_OVERFLOW("栈溢出", true),
        OUT_OF_MEMORY("内存不足", true),
        PANIC("内部错误（panic）", true),
        ABORT("异常终止（abort）", true),
        ACCESS_VIOLATION("访问违例", true),
        UNKNOWN("原因不明", false),
    }

    /** 给日志和通知看的一句话，例如「栈溢出，退出码 0xC00000FD」。 */
    fun describe(): String = buildString {
        append(kind.label)
        code?.let { append("，退出码 ").append(formatCode(it)) }
    }

    companion object {
        // Windows 的 NTSTATUS，Java 里是负数
        private const val STATUS_STACK_OVERFLOW = 0xC00000FD.toInt()
        private const val STATUS_STACK_BUFFER_OVERRUN = 0xC0000409.toInt() // Rust 的 abort 走 __fastfail
        private const val STATUS_ACCESS_VIOLATION = 0xC0000005.toInt()
        private const val STATUS_NO_MEMORY = 0xC0000017.toInt()
        /** Rust 程序主线程 panic 时的退出码。 */
        private const val RUST_PANIC = 101

        /**
         * [code] 为 null 时进程退出码没取到。[clue] 是退出前几秒内 stderr 里的崩溃线索，比退出码更具体，优先用它；
         * Windows 上 emmylua_ls 栈溢出时 stderr 先写出正在分析的文件。
         */
        fun classify(code: Int?, clue: StderrClue?): ServerExit {
            if (clue != null) return ServerExit(code, clue.kind, clue.file)
            val kind = when (code) {
                null -> Kind.UNKNOWN
                0 -> Kind.NORMAL
                // Windows 上 TerminateProcess（任务管理器「结束任务」）默认给 1；Unix 上被 SIGKILL / SIGTERM 是 128 + 信号
                1, 137, 143 -> Kind.KILLED
                STATUS_STACK_OVERFLOW -> Kind.STACK_OVERFLOW
                STATUS_NO_MEMORY -> Kind.OUT_OF_MEMORY
                STATUS_STACK_BUFFER_OVERRUN, 134 -> Kind.ABORT
                STATUS_ACCESS_VIOLATION, 139 -> Kind.ACCESS_VIOLATION
                RUST_PANIC -> Kind.PANIC
                else -> Kind.UNKNOWN
            }
            return ServerExit(code, kind)
        }

        /** 负数（Windows 的 NTSTATUS）按十六进制写，其余照写。 */
        fun formatCode(code: Int): String = if (code < 0) "0x%08X".format(code) else code.toString()
    }
}

/** stderr 里一行崩溃线索：哪种崩溃、在分析哪个文件。 */
data class StderrClue(val kind: ServerExit.Kind, val file: String? = null) {
    companion object {
        private val OVERFLOW_FILE = Regex("""stack overflow, last file on this thread: (.+)$""")

        /**
         * 认一行 stderr。栈溢出那两行（先文件、后「has overflowed its stack」）分开到达，
         * 所以文件那一行单独返回带文件的线索，调用方留着最近的一条。
         * 请求里的 panic 会被 emmylua_ls 接住、不退出，所以 panic 只作线索，退出时离得近才算数。
         */
        fun parse(line: String): StderrClue? {
            OVERFLOW_FILE.find(line)?.let { return StderrClue(ServerExit.Kind.STACK_OVERFLOW, it.groupValues[1].trim()) }
            return when {
                line.contains("has overflowed its stack") -> StderrClue(ServerExit.Kind.STACK_OVERFLOW)
                line.contains("memory allocation of") && line.contains("failed") -> StderrClue(ServerExit.Kind.OUT_OF_MEMORY)
                line.contains("panicked at") || line.contains("panicked while") -> StderrClue(ServerExit.Kind.PANIC)
                else -> null
            }
        }
    }
}

/**
 * 崩溃循环保护：[windowMs] 内意外退出 [maxExits] 次就不再自动重启，交给用户决定。
 * 不和 LSP4IJ 的「10 分钟 20 次就禁用」叠在一起，同一个坏文件也不会让服务器一轮轮重建索引吃 CPU。
 */
class CrashLoopGuard(
    private val maxExits: Int = 3,
    private val windowMs: Long = 10 * 60_000L,
    private val now: () -> Long = System::currentTimeMillis,
) {
    private val exits = ArrayDeque<Long>()

    /** 记一次意外退出；返回 true 表示还可以自动重启。 */
    @Synchronized
    fun recordExit(): Boolean {
        val t = now()
        while (exits.isNotEmpty() && t - exits.first() >= windowMs) exits.removeFirst()
        exits.addLast(t)
        return exits.size < maxExits
    }

    /** 窗口内的意外退出次数。 */
    @Synchronized
    fun recentExits(): Int {
        val t = now()
        return exits.count { t - it < windowMs }
    }

    /** 用户手动重启后重新计数。 */
    @Synchronized
    fun reset() = exits.clear()
}
