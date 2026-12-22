# emmylua_ls 的生命周期：掉线的原因、检测和恢复

状态：用户 2026-12-15 同意按建议做（第 7 节两项都按建议：默认一直保持运行；卡住只提示）。实现见第 8 节。

## 现象

IDEA 开着很久之后再回来，Lua 文件没有语义高亮（函数、成员、参数的颜色），要手动重启语言服务器或重开 IDE 才恢复。emmylua_ls 是 IDE 拉起的独立进程，看起来像是「时间长了被杀掉」。

本文回答三件事：进程为什么会没；没了以后怎么自动恢复（包括用户提议的「IDEA 回到前台时检查」）；生命周期上还有哪些相关问题。

依据：本仓库 dev（2.6.33）的代码、`native/emmylua-analyzer-rust` 的代码、LSP4IJ 0.30.1 源码（用户机器上的版本；写这份文档时插件编译用 0.21.0，2026-12-22 起也是 0.30.1）。下文凡是「LSP4IJ 会……」都是读源码得出的，没在 IDE 里实测，第 6 节列了要实测的项。

## 1. 进程为什么会没

按可能性从高到低。

### 1.1 LSP4IJ 自己把它停了（最可能）

LSP4IJ 在**最后一个 Lua 文件关掉后 5 秒**停止语言服务器：`LanguageServerWrapper.maybeShutdown()` → `startStopTimer()`，延时取服务器定义的 `lastDocumentDisconnectedTimeout`，没配时默认 5 秒（`LanguageServerDefinition.DEFAULT_LAST_DOCUMENTED_DISCONNECTED_TIMEOUT`）。只有 `LSPClientFeatures.keepServerAlive()` 返回 true、或有人持有 keep-alive 才不停。

我们在 `emmylua-core.xml` 里没配这个属性，`EmmyLuaServerFactory` 也没覆盖 `keepServerAlive()`，所以就是 5 秒。

UE 项目里很常见的用法是：长时间在看 C++、蓝图或别的文件，Lua 标签页都关了（或被「标签页数上限」挤掉了），过一会儿再打开 Lua 文件。这时 emmylua_ls 早已停掉，要冷启动：用户项目实测约 18 秒（读 3 万个声明文件 + 9200 个脚本、建索引），加载期间没有语义高亮。如果恢复链路上再出点问题（见第 2 节），颜色就一直不回来。

这不是「被杀」，但用户看到的效果一样，而且是唯一一个**每天都会发生**的原因。

### 1.2 emmylua_ls 自己退出

- **栈溢出**：已经做了 64 MB 线程栈 + 栈预算兜底（`crash_context`，见 `FORK.md`），已知的几条无限递归也修了，但没有理论保证。插件现在能识别（`EmmyLuaStderrLog`）并弹通知。
- **主循环里 panic**：请求里的 panic 由 `catch_unwind` 变成错误响应，不会退出；但 `run_ls` 外层、主循环本身、`resume_unwind`（`analysis_state.rs` 的 `run_blocking_with`）这些路径上的 panic 会让进程退出。插件把 panic 那行记进 idea.log，但不会通知、也看不出进程是不是因此退出。
- **内存分配失败**：Windows 没有 Linux 那样的 OOM killer，系统不会挑进程杀；而是提交内存（commit）到上限后分配失败。Rust 分配失败时打印 `memory allocation of N bytes failed` 然后 abort。用户项目 emmylua_ls 空闲约 1.1 GB、加载和诊断时更高，IDEA 自己也几 GB，再加上 UE 编辑器，页面文件不大的机器上确实可能碰到。插件现在**不识别这一行**，只会当普通 stderr 记下（每个进程最多 200 行，后面的就丢了）。

### 1.3 被外部杀掉

任务管理器、杀毒软件、清理工具、用户脚本。Windows 本身不会因为空闲或休眠杀后台进程（睡眠、休眠唤醒后进程和管道都还在）。

### 1.4 进程还活着，但不响应

效果和死了一样：LSP4IJ 的语义高亮在高亮 pass 里**不限时**等服务器（`LSPSemanticTokensHighlightVisitor.getSemanticTokens` 用 `awaitWithCheckCanceled`），服务器卡住时编辑器不卡，但颜色一直不出来。以前的卡死点见项目记忆「LSP4IJ 卡死点」，那几处（选词、折叠）已经改成限时，语义高亮这条没有。

### 1.5 现在分不清是哪一种

这是眼下最大的问题，修之前得先能看清：

- 正常停止（5 秒计时、设置变更重启、关项目）和意外退出在 idea.log 里都只有一行「emmylua_ls 停止」（`EmmyLuaServerConnection.stop()`，意外退出时 LSP4IJ 收尾也会调它）。
- 没记退出码。Windows 上退出码能直接说明原因：`0xC00000FD` 栈溢出、`0xC0000409` Rust abort（含分配失败、panic 时再 panic）、`0xC0000005` 访问违例、`1` 多半是被 `TerminateProcess`（任务管理器）杀掉、`0` 正常退出。
- emmylua_ls 自己的日志（`%LOCALAPPDATA%\emmylua_ls\logs`）**每次启动清空**（`logger/mod.rs` 用 `truncate(true)`）。崩溃后一旦重启，崩溃前的日志就没了。
- 分配失败那一行不识别（上面 1.2）。

## 2. 掉线以后现在会发生什么

以 LSP4IJ 0.30.1 为准。

1. 进程意外退出：`LSPProcessListener.processTerminated` 发现不是 LSP4IJ 自己停的，调各个「意外停止」回调；`LanguageServerWrapper` 记下 `serverError`，调 `stop()`：**断开所有打开的文档**，并 dispose 它们的 `LSPFileSupport`（取消挂着的请求、丢掉缓存的语义 token 等）。按 LSP4IJ 的「错误报告」设置可能弹一条「The server was stopped unexpectedly」。
2. **不会马上重启**。要等下一次有 LSP 请求（高亮 pass、悬停、补全……）调到 `start()` 才重启：第一次立即，之后每次间隔翻倍（1 秒起，最多 30 秒）。**10 分钟内重启 20 次就禁用这个服务器**（`setEnabled(false)`），之后要用户在 LSP4IJ 里手动启用。插件编译用的 0.21.0 更严：没有 10 分钟窗口，一个 IDE 会话里累计 20 次就禁用。
3. 重启时 `filesToReconnect` 只在旧连接还在时才收集，意外退出后旧连接已经清掉了，所以**只连上发起请求的那个文件**，别的打开着的 Lua 文件等它们自己有请求时才连。
4. 新进程重新加载整个工作区（用户项目约 18 秒）。加载完 emmylua_ls 发 `workspace/semanticTokens/refresh`（我们加的，见 `FORK.md`），但 LSP4IJ 的 `refreshEditorFeatures` **只刷新已连接的文档**（`wrapper.getOpenedDocuments()`）。没连上的编辑器保持原样，直到它被编辑、切换或别的原因重跑高亮 pass。
5. 1.1 的主动停止走的是正常 `stop()`，没有 `serverError`，之后打开 Lua 文件就正常启动，同样经过第 4 步的冷加载。

所以「回来看不到颜色」很可能是这几步凑在一起：服务器已停（多半是 1.1）→ 切回编辑器触发一次高亮 pass → 冷启动 → 这次请求在加载期间超时或拿到空结果 → 加载完的 refresh 没覆盖到这个编辑器（或者服务器已被 LSP4IJ 禁用）。第 6 节的实测会确认具体卡在哪一步。

## 3. 方案

目标：不管哪种原因，**用户不用做任何事，颜色在服务器加载完后自动回来**；能不停的就不停；正常情况下不多花 CPU 和内存（「效果不能差」）。

### 3.1 别无谓地停（对应 1.1）

覆盖 `LSPClientFeatures.keepServerAlive()`：项目开着就让 emmylua_ls 一直运行，不因为 Lua 标签页全关了就停。0.21.0 和 0.30.1 都有这个方法。

- 好处：消掉最常见的掉线；Agent 用 `lua_code` 时也不用先等冷启动。
- 代价：没打开 Lua 文件时也常驻内存（用户项目空闲约 1.1 GB）。
- 做成设置项「没有打开 Lua 文件时保持 emmylua_ls 运行」，**建议默认开**。不想占内存的用户可以关掉，关掉时把停止延时从 5 秒放宽到 30 分钟（`lastDocumentDisconnectedTimeout`），短暂关标签页不至于冷启动。

### 3.2 掉了马上自己起来（主方案，对应 1.2、1.3）

事件驱动，不等用户操作：

1. `EmmyLuaServerConnection` 自己注册「意外停止」回调，并在子类里通过 `getProcessHandler()` 拿到退出码（0.21.0、0.30.1 都是 protected 方法）。
2. 意外退出时：写一条 idea.log（退出码和它的含义、运行了多久、stderr 最后 20 行、最后在分析的文件），然后等 1 秒在后台调 `LanguageServerManager.start(emmylua)`。
3. 启动后**把所有打开的 Lua 编辑器连上并重跑高亮**：对每个打开的 Lua 文件经 LSP4IJ 的服务访问接口连接（相当于它自己有请求时做的事），再 `DaemonCodeAnalyzer.restart(psiFile)`。
4. 工作区加载完（`EmmyLuaProgressFeature` 收到「Load workspace」的 end）时，插件自己对所有打开的 Lua 文件再 `DaemonCodeAnalyzer.restart` 一次，不依赖 LSP4IJ 只刷新已连接文档的 refresh。这一条对正常启动也有用（项目刚打开时同样的问题）。
5. **崩溃循环保护**：插件自己计数，10 分钟内意外退出 3 次就不再自动重启，弹通知说明原因（退出码、崩在哪个文件），带「重启」和「打开日志目录」按钮。这样不会和 LSP4IJ 的「20 次就禁用」叠在一起，同一个坏文件也不会一直 18 秒一轮地重建索引吃 CPU。
6. 通知策略：被外部杀掉（退出码 1）自动恢复时不打扰，状态栏已有加载进度；真崩溃（栈溢出、abort、访问违例）照现在的方式弹一条，说清原因，现在的栈溢出通知合进来。

### 3.3 IDEA 回到前台时检查（用户提议，作为兜底）

监听 `ApplicationActivationListener.applicationActivated`，距上次检查不到 30 秒就跳过。对每个打开着、有 Lua 编辑器的项目：

- 服务器已停 → 按 3.2 恢复。
- 被 LSP4IJ 禁用 → 通知「EmmyLua 语言服务器被禁用了」，带「重新启用」按钮（禁用是 LSP4IJ 的决定，不自动改回）。
- 在运行 → 发一次轻量探测（3.4），5 秒没回而且没有正在进行的加载 / 诊断进度 → 判为「疑似卡住」，提示用户，带「重启」按钮，同时记日志。**不自动杀**：可能只是在算一个很慢的文件，杀掉要 18 秒重建，反而更差。

为什么只做兜底：3.2 在掉线当时就恢复，等用户回到 IDEA 时多半已经加载完了。前台检查覆盖事件管不到的情况：服务器被禁用、进程活着但卡住、旧版本留下的状态。

### 3.4 探测：在 emmylua_ls 里加 `emmy.ping`

LSP 没有标准的 ping。在 emmylua_ls 加一个 `workspace/executeCommand` 命令 `emmy.ping`（和 `emmy.memoryUsage` 同一套），分两层：

- 默认：**主循环收到就回**，不排队、不拿分析锁，加载期间也回。证明进程和主循环活着。
- `{"analysis": true}`：在阻塞池里拿一次分析读锁再回，同时回报当前是否在加载 / 诊断。证明分析没卡死。

前台检查先发第一种，回了再发第二种；日志里能分出「主循环卡住」和「分析卡住」。要改 Rust 代码，按约定在 `FORK.md` 记一笔。

### 3.5 方案对比

| 方案 | 能发现 | 恢复时机 | 代价 | 结论 |
| --- | --- | --- | --- | --- |
| LSP4IJ 自带的懒重启 | 进程退出 | 等下一次请求；只连发请求的那个文件；20 次后禁用 | 无 | 现状，不够 |
| 保持运行（3.1） | ——（避免主动停） | —— | 常驻内存约 1 GB，可关 | 采用 |
| 退出事件自动重启（3.2） | 进程退出 | 立即 | 几乎没有 | 采用，主方案 |
| 回到前台检查（3.3） | 退出、被禁用、卡住 | 回到 IDEA 时 | 每次激活一次状态读取 + 一个 ping | 采用，兜底 |
| 定时心跳（每 N 秒 ping） | 退出、卡住 | 下一个周期 | 一直发请求；加载、诊断期间回得慢，容易误判；退出已经有事件 | 不采用 |
| 卡住时自动杀掉重启 | 卡住 | 立即 | 误杀正在算慢文件的服务器，18 秒重建 | 不采用，只提示 |
| 外部看门狗进程 | —— | —— | 多一个进程，复杂 | 不采用 |

## 4. 顺带找出的其他问题

| # | 问题 | 影响 | 建议 |
| --- | --- | --- | --- |
| 1 | 加载完的 `semanticTokens/refresh` 只刷新 LSP4IJ 已连接的文档（第 2 节第 4 步） | 重启后、项目刚打开时有的编辑器一直没颜色 | 3.2 第 4 条，插件自己重跑高亮 |
| 2 | 正常停止和意外退出日志一样，没有退出码 | 用户反馈时看不出原因 | 区分两者，记退出码和含义 |
| 3 | emmylua_ls 日志每次启动清空 | 崩溃后重启就丢了崩溃前的日志 | emmylua_ls 启动时把上一份改名为 `emmylua_ls.prev.log` 再新建 |
| 4 | 分配失败（`memory allocation of … failed`）不识别 | 内存不够导致的退出没人知道 | `EmmyLuaStderrLog` 识别，通知「内存不足」并提示关掉「诊断整个工作区」等 |
| 5 | LSP4IJ 禁用服务器后只有它自己的一条通知 | 用户错过就一直没颜色，只能重开 IDE | 3.3 回到前台时再提醒，带「重新启用」 |
| 6 | 编译用 LSP4IJ 0.21.0，用户运行 0.30.1；0.21.0 的「累计 20 次就禁用」没有时间窗口 | 用 0.21.0 的用户开久了更容易被禁用；也看不到 0.30 的修复 | 把编译版本和 `plugin.xml` 的依赖下限升到 0.30.x（编译版本 2026-12-22 已升到 0.30.1；`plugin.xml` 没法写依赖下限） |
| 7 | `EmmyLuaServer.restart()` 先 stop 再马上 start，旧进程 shutdown 最多 5 秒 | 设置变更时新旧两个进程同时在，内存瞬间翻倍 | 等旧进程停完再起（stop 返回的 future），小改动 |
| 8 | 编辑产生的碎片不整理：整理（`compact_file_caches`）只在建完索引和诊断结束时做 | 开得越久常驻内存可能越高，离 1.2 的分配失败越近 | 先量：用 `examples/edit_file.rs` 连续编辑上万次看常驻增长；确实涨再加「IDEA 失去焦点 5 分钟后整理一次」（要新命令，先量后定） |
| 9 | 加载中途崩溃时 `WorkspaceLoadEstimate` 是否会记下这次不完整的用时 | 下次进度估计偏 | 核对，只在收到 end 时记录 |
| 10 | `lua_code` 遇到服务器停着会顺手 start（`EmmyLuaCodeBackend.serverState`），但服务器被 LSP4IJ 禁用时 start 无效，Agent 要等满 60 秒 | Agent 白等 | 禁用时直接返回 `engine_unavailable`，`message` 说明怎么重新启用 |
| 11 | 「EmmyLua 内存占用」窗口在服务器停着时的表现 | 可能空白或报错 | 显示「服务器没有运行」，带「启动」按钮 |
| 12 | IDEA 被强杀时 emmylua_ls 会不会留下来（stdin 关了以后主循环是否退出） | 孤儿进程占 1 GB 以上内存 | 写个测试：关掉 stdin 后进程应在几秒内退出；不退就在 EOF 时退出 |

## 5. 实施计划

每一步单独一个 PR（base dev），可以分别合：

1. **先看清**：区分正常停止和意外退出、记退出码和含义、stderr 尾巴、识别分配失败、emmylua_ls 保留上一份日志（问题 2、3、4）。不改行为，出包后就能从用户的 idea.log 看出到底是哪种。
2. **保持运行**：`keepServerAlive` + 设置项（3.1）。
3. **自动恢复**：退出事件自动重启、连上所有打开的 Lua 文件、加载完重跑高亮、崩溃循环保护（3.2，问题 1）。
4. **前台检查和探测**：`emmy.ping`、`ApplicationActivationListener`、被禁用 / 疑似卡住的提示（3.3、3.4，问题 5、10、11）。
5. 其余小项：重启等旧进程（7）、进度估计（9）、孤儿进程（12）；LSP4IJ 升级（6）和空闲整理内存（8）先量再定，单独讨论。

## 6. 验证

**确认原因（不用等代码）**：在用户的 idea.log 里搜「emmylua_ls 启动」「emmylua_ls 停止」和「stopped unexpectedly」，看没颜色之前服务器是怎么停的；或者关掉所有 Lua 标签页等 10 秒，看「语言服务器」窗口里 EmmyLua 是否变成已停止。第 1 步出包后日志会直接写原因。

**IDE 手测清单**（云端编不了 IntelliJ 插件，要在用户机器上点）：

- 关掉所有 Lua 标签页，过 10 分钟再打开：立即有颜色，没有加载进度。
- 任务管理器结束 emmylua_ls：几秒内自动起来；加载完后，**所有**打开着的 Lua 编辑器都恢复颜色，不用点它们。
- 10 分钟内连续结束 3 次：不再自动起来，弹通知，「重启」按钮能用。
- 在 LSP4IJ 里禁用 EmmyLua，切到别的窗口再切回来：提示被禁用，「重新启用」能用。
- 资源监视器里「挂起进程」emmylua_ls，切走再切回：提示疑似卡住；恢复进程后不误报。
- 正常使用（打开、编辑、切换文件）：没有多余的通知，加载时间不变。

**云端能测的**：`emmy.ping` 两层的单测；Python LSP 客户端（项目记忆里的 `client.py` 那类）验证加载期间 ping 照样秒回、stdin 关闭后进程退出；插件里纯逻辑（退出码解释、崩溃计数、节流）写成不依赖 IntelliJ 的类单测。

## 7. 需要用户定的

- 3.1 默认「一直保持运行」（多占约 1 GB 内存，打开 Lua 文件不用再等）还是只把停止延时放宽到 30 分钟？建议一直保持运行。
- 3.3 疑似卡住时只提示、不自动重启？建议只提示。

## 8. 实现情况（2026-12-15）

- 诊断：`EmmyLuaServerConnection` 区分 IDE 停止和进程自己退出，记退出码；`ServerExit` 按退出码和 stderr 线索（栈溢出及文件、`memory allocation of … failed`、panic，退出前 5 秒内的才算）分类；idea.log 记运行时长和 stderr 最后 20 行。emmylua_ls 的日志启动时把上一份改名为 `*.prev.log`。
- 保持运行：`LuaSettings.keepServerRunning`（默认开，设置页「没有打开 Lua 文件时也保持 emmylua_ls 运行」），覆盖 `keepServerAlive()`；`emmylua-core.xml` 里 `lastDocumentDisconnectedTimeout="1800"`。
- 自动恢复：`EmmyLuaServerRecovery.onUnexpectedExit`，`CrashLoopGuard`（10 分钟 3 次）；通知带「打开日志目录」（`EmmyLuaServerLocator.logDir`），放弃时带「重启 emmylua_ls」。`EmmyLuaProgressFeature.finishLoad` 调 `workspaceLoaded()` 重跑所有打开的 Lua 文件的高亮。
- 前台检查：`EmmyLuaActivationListener` → `checkOnActivation()`；`emmy.ping` 见 `FORK.md`。实测（3000 文件工作区，debug 版）：加载中主循环 ping 10 毫秒内回 `loading: true`，分析 ping 排到加载完才回，加载完主循环 ping 1 毫秒。
- `lua_code`：服务器被 LSP4IJ 禁用时直接返回不可用并说明怎么重新启用。
- 问题 9（进度估计）：核对过，`measured()` 只在收到加载完成时有值，崩溃中断的加载不会记，不用改。
- 问题 11（内存窗口）：服务器没运行时已显示「没有取到数据：emmylua_ls 没在运行……」，不用改。
- 问题 12（孤儿进程）：实测关掉 stdin 后 emmylua_ls 1.7 秒内退出（退出码 0），不用改。
- 问题 7（2026-12-22 做了）：重启只调 LSP4IJ 的 `start`（对起过的服务器就是重启，不再先 `stop` 把它禁用一下），新进程启动前最多等旧进程 3 秒退出（`EmmyLuaClient.awaitOldProcess`）。
- 没做：问题 6（升级编译用的 LSP4IJ）和问题 8（空闲整理内存）按第 5 节先量再定。
