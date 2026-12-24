# IntelliJ-EmmyLua · 开发约定

给在这个仓库里工作的 AI 编码助手（Codex、Claude Code 等）和开发者看。`CLAUDE.md` 只引用本文件，规则只改这一份。

## 语言支持（LSP）

设计见 `docs/design/lsp-migration.md`。

- 语义（跳转、补全、引用、诊断、格式化、语义高亮……）全部由 emmylua_ls 提供，经 LSP4IJ 接入。**不要再往 IDE 里加 PSI 级的语义代码**；缺什么先看 emmylua_ls 是否支持、`.emmyrc.json` 怎么配。
- IDE 侧只有 `lexer/LuaLexer.kt`（手写词法器）+ 扁平 PSI，用于高亮、括号、注释、调试器取名字，以及「结构」窗口的大纲（`structure/LuaOutline`，只认顶层声明，不做语义；不用 emmylua_ls 的 documentSymbol，原因见设计文档）。
- 插件给 emmylua_ls 的配置只通过 `lsp/EmmyLuaWorkspaceConfig`（`workspace/configuration` 的 `emmylua` 段）下发；数组与用户 `.emmyrc.json` 取并集，标量会覆盖，所以用户有配置文件时不下发标量。
- 格式化：emmylua_ls 内置的 `emmylua_formatter` 只读项目里的 `.luafmt.toml` / `luafmt.toml`（不读 `.editorconfig`、`.emmyrc.json`），缩进由 IDE 随请求发送。不要恢复 IDE 侧的 FormattingModel；插件只给「新建 .luafmt.toml」模板（`project/LuaFormatterConfig`）和 `schemas/luafmt.schema.json`，升级 emmylua_ls 时对着上游 `emmylua_formatter/src/config/mod.rs` 核对字段。emmylua_formatter 的 `align.table_field` 只对齐源码里已经有对齐迹象（`=` 前两个以上空格）的表，所以整个文件的格式化由 `format/LuaFormattingService` 接管：按词法器给表字段 `=` 前补两个空格（`format/LuaAlignHints`），交给插件自带的同版本 `luafmt`（出包脚本和 emmylua_ls 一起下，放 `server/<平台>/`），项目里没有 `.luafmt.toml` 时用模板当默认配置；选中一段、设置里关掉（`LuaSettings.alignTableFields`）、没有 luafmt 时交回 LSP4IJ。luafmt 的结果再经 `format/LuaFormatFixups` 修它的已知毛病（匿名函数后还有参数时 `)` 单独一行），只认这类固定形状、不做别的排版。升级 emmylua_ls 时看上游是否改成主动对齐、修了这些毛病，改了就删掉这层。
- 注释翻译（照 UEToVS 的 Quick Info 翻译，`translation/`）：不做语义，只翻译 emmylua_ls 悬停文档里的文字和选中的文字。纯逻辑（切段、三个免费服务、缓存、服务）不依赖 IntelliJ，单测在 `translation/TranslationTest.kt`。LSP4IJ 的悬停一次算完 HTML，所以开着翻译时 `EmmyLuaHoverFeature.isEnabled` 对 Lua 让出，由 `TranslatedHoverTargetProvider` 自己要悬停、用 `DocumentationResult.updates` 把译文补上；网络请求只在后台线程，界面线程只查内存缓存。
- 工作区剪枝（`project/WorkspaceIgnoreDirs`）：emmylua_ls 没有磁盘缓存，每次启动都整个走工作区、读全部 .lua 再建索引，而只有 `workspace.ignoreDir` 能整棵剪掉目录（`ignoreGlobs` 逐个文件比对）。插件下发 `ignoreDir`（相对工作区根）：版本管理和 IDE 目录（`.git`、`.idea`……），UE 项目和各插件的 `Binaries`、`DerivedDataCache`、`Saved`、`Intermediate` 下除 `UELink`、`IntelliSense` 外的子目录；库目录和它们的上级不剪（ignoreDir 对库目录同样生效）。
- 后台进度（`lsp/EmmyLuaProgressFeature`）：emmylua_ls 的「Load workspace」只报阶段文字（`Collecting files`、`Indexing N files`），读文件和建索引各是一整次调用、不报百分比，所以按本项目上次实测用时估进度（`lsp/WorkspaceLoadEstimate`，记在项目的 workspace.xml，第一次打开没有历史时保持不确定进度），状态栏那一行写阶段、文件数和「约 N%」；「Diagnose workspace」服务器自己报百分比，照用。升级 emmylua_ls 时对着上游 `handlers/initialized/mod.rs` 核对阶段文字；上游改成报真实百分比时删掉估计。
- 多线程（emmylua_ls 侧，2026-12-22）：跨文件查找一律用 `SemanticDatabase::search_files_with(&[词], …)`（先按文本筛文件，再用 rayon 所有核一起查，结果按文件顺序），没有词可筛时用 `search_files`；不要自己循环 `file_ids()` 逐个建 `SemanticModel`（释放掉的语法树会被全部重新解析，又慢又占几百 MB），也不要自己开线程。结果必须和线程数、调度无关：并行算、按文件顺序合并。成员的引用要连同同一字段的其他声明（`declarations_of_member`）一起找，并按类型解析（`member_reference_ranges`）；代码透镜、调用层次的数目要和查引用一致，走 `usage_ranges`；只有找实现只用引用索引（`indexed_member_ranges`），图快。回包经 `ClientProxy::reply` 直接写成 JSON 文本（`server/transport.rs`），处理函数返回带类型的结果，不要先转成 `serde_json::Value`（大结果会多占几百 MB 且不还给系统）。
- 内存（emmylua_ls 侧，见 `FORK.md`）：语法树、流程图和事实表里的使用点（`FileUses`）不常驻，由文本重建；建完索引、诊断工作区期间和结束时释放（`release_file_caches`），同时把常驻的事实表、各索引、引用表和文件文本复制整理一遍让空页还给系统（复制品从专用的 mimalloc 堆分配、分批归还，否则会填进旧页的空位把旧页钉住）。建事实表时算出来、能由文本重建的都放进 `FileUses`（使用点、作用域），常驻的只留声明、成员、类型和签名；`Decl` / `Member` / `Signature` 里少见的字段放 `extras: Option<Box<..>>`，能算的（`id()`、`module_path()`）不存。查找表用 `position_index`：一个键一个位置用 `PositionIndex`（只存哈希和位置的开放寻址表），一个键多个位置用 `MultiIndex`，按起点找用 `StartIndex`；不要再加 `HashMap<键, 位置>`，也不要「每个元素从头扫一遍声明 / 成员」（几千个方法的文件会平方级变慢）。成员索引只存跨文件能看到的成员（`index/members.rs`），文件自己的成员现查事实表；导出表不存，用时从事实表算（`exports.rs`）；引用表是排好序的扁平数组，依赖键只存哈希（`index/references.rs`）。UE 样例（19295 文件）空闲约 500 MB。
- 内存窗口（`lsp/memory`）：状态栏右下角的按钮（`LuaMemoryWidgetFactory`）打开「EmmyLua 内存占用」，向 emmylua_ls 发 `workspace/executeCommand` 的 `emmy.memoryUsage`（我们加的命令，见 `FORK.md`），分「各部分 / 各工作区 / 占用最多的文件」三页显示，可导出 CSV 或 JSON（原始回包）。各部分的大小是服务器实测的（复制一份数分配了多少字节），语法树按源码大小估算；和进程占用的差额列成「未归类」。部分的显示名在 `LuaMemoryReport.SECTION_TITLES`，服务器加了新的部分要在这里补名字；解析和导出不依赖 IntelliJ，单测在 `LuaMemoryReportTest`。
- 工作区诊断（用户 2026-12-08 定）：默认只诊断编辑器里打开的文件，设置「诊断整个工作区」（`LuaSettings.diagnoseWorkspace`）勾上才在加载后整遍诊断；经环境变量 `EMMYLUA_WORKSPACE_DIAGNOSTICS` 交给 emmylua_ls，改了重启服务器；关着时 emmylua_ls 不声明 `workspaceDiagnostics`（LSP4IJ 0.30 起只要声明了就主动拉 `workspace/diagnostic`，绕过这个开关；整遍诊断时打开文件要等正在诊断的文件，着色晚几秒）。打开的文件和索引里文本一样时 emmylua_ls 不更新（磁盘文件读进来时 `\r\n` 换成 `\n`，和 IDE 发的一致），否则更新要等所有在跑的请求。emmylua_ls 加载完工作区后发 `workspace/semanticTokens/refresh`（随项目恢复的编辑器在加载期间要的高亮会超时丢掉），释放缓存时保留打开的文件。诊断工作区结束的 IDEA 通知只在有错误或警告时才发（用户 2026-12-09：没问题不要弹），错误、警告数由 `EmmyLuaLanguageClient.publishDiagnostics` 按文件记下。
- 打开文件的着色（2026-12-18，`lsp/LuaFirstOpenTokens`）：正常那条路（IDE 高亮 pass → LSP4IJ → emmylua_ls）打开文件后 0.6–1.1 秒才出颜色，LSP4IJ 发完 didOpen 固定睡 500ms 才放行这个文件的请求（`DocumentContentSynchronizer.WAIT_AFTER_SENDING_DID_OPEN`，写死、改不了），高亮 pass 本身也晚几百毫秒才开始。所以刚打开的文件（没有未保存的改动）由插件在后台线程直接向 emmylua_ls 要一次 `semanticTokens/full`（索引里已有磁盘上的内容，不用等 didOpen），自己解码、按 `EmmyLuaSemanticTokensColors` 配色加到文档标记层上垫底；LSP4IJ 那条路照常，1.5 秒后第一次高亮 pass 跑完或文档一改就撤掉这层。不要让 LSP4IJ 的着色让出（它按文档版本缓存结果，让出时记下的空结果会把颜色清掉），也不要把编辑后的着色改成直连（请求可能抢在 LSP4IJ 的 didChange 前面）。emmylua_ls 侧同一文件的着色请求共用结果、不互相取消（见 `FORK.md`）。量时间线用 `modules/ide-tests` 的 `openFileHighlightTimeline`（CI 的 ide-tests 日志里的 `highlight timeline:` 和 `first open trace:`）；LSP4IJ 去掉那 500ms 时可以删掉这层。
- `need-check-nil` 默认关闭（用户 2026-12-11 定：`T|nil` 字段上每处调用都报「可能为 nil」是噪音），在 emmylua_ls 的 `is_code_default_enable` 里关，要用的项目在 `.emmyrc.json` 的 `diagnostics.enables` 里开。成员解析（跳转、高亮、悬停）对 `T|nil` 按 `T` 走。
- 插件自己要用 emmylua_ls 时只经 `lsp/EmmyLuaClient`（项目级服务）：`current` 是正在运行的连接（不等、不启动），`send` 发请求（服务器停了马上以 `ServerStoppedException` 结束，不会一直等），`ask(file, 毫秒)` 等文件交给服务器后发请求并限时等结果，`start` / `restart` / `status` 管起停。不要再直接调 LSP4IJ 的 `LanguageServerManager`：它的 `getLanguageServer(id).getNow(null)` 几乎总是 null（2026-12-07 到 12-22 折叠和扩选因此一直没取到结果），会顺手启动停着的服务器，缓存下来的 `LanguageServerItem` 在服务器重启后还连着旧进程；`start(id)` 在没打开 Lua 文件时什么都不做。连接随进程起停的逻辑在 `lsp/ServerLink`（不依赖 LSP4IJ，单测 `ServerLinkTest`）。
- `plugin.xml` 声明 `require-restart="true"`：插件在 IDE 进程里起 MCP 的 HTTP 服务、调试器线程和 emmylua_ls 进程，热卸载卸不干净，IDE 每次更新都弹「插件未完全卸载」（用户 2026-12-12 嫌烦）；声明后更新直接提示重启。
- 崩溃兜底（`lsp/EmmyLuaServerEvents`）：emmylua_ls 崩了不会发进度 end，服务器停止或 stderr 报栈溢出时取消还在跑的进度条，并用 IDEA 通知（组 `EmmyLua Language Server`）说明崩在哪个文件；emmylua_ls 自己按栈用量放弃过深的推断（`crash_context`，见 `FORK.md`），正常不该再栈溢出。
- 掉线恢复（`lsp/EmmyLuaServerRecovery`，设计见 `docs/design/lsp-lifecycle.md`，用户 2026-12-15 定）：默认项目开着就保持 emmylua_ls 运行（`LuaSettings.keepServerRunning`，覆盖 `keepServerAlive`；LSP4IJ 默认最后一个 Lua 文件关掉 5 秒就停，关掉设置时按 `lastDocumentDisconnectedTimeout` 30 分钟）。进程自己退出时 `EmmyLuaServerConnection` 记退出码和 stderr 线索（`ServerExit`），1 秒后重启、对所有打开的 Lua 文件重跑高亮（LSP4IJ 只连发请求的文件，`semanticTokens/refresh` 只刷已连接的），工作区加载完再重跑一次；10 分钟内第 3 次退出就停下来通知（`CrashLoopGuard`）。IDEA 回到前台时（`EmmyLuaActivationListener`，30 秒节流）查一次：没在运行就拉起、被 LSP4IJ 禁用就提示重新启用、在运行就发 `emmy.ping`（主循环一层、分析一层），不响应只提示不自动杀。不做定时心跳。
- 版本：`gradle.properties` 的 `lsp4ijVersion`、`emmyLuaLsVersion`（我们这份 emmylua_ls 基于的上游版本）。
- emmylua_ls 自己维护（用户 2026-12-07 定）：源码在 `native/emmylua-analyzer-rust`（导入自上游主干 da8bf4c，比最新发布版 0.25.1 新，用户 2026-12-07 选的；改动记在它的 `FORK.md`），出包由 `.github/workflows/emmylua-ls.yml` 现编各平台 emmylua_ls 和 luafmt，不再下载上游的预编译版；本地用 `.github/scripts/build-emmylua-ls.sh` 编本机平台到 `build/emmylua-ls/`，Gradle 放进插件的 `server/<平台>/`。改 Rust 代码后跑 `cargo test -p emmylua_ls -p emmylua_code_analysis`，再跑回归把关 `tools/regression/run.py`（诊断逐条对比 + 性能对基线，CI 的 `emmylua_ls regression` 也跑；有意改变诊断或性能时 `--update` 重写基线并一起提交，见 `tools/regression/README.md`；时间按机器快慢折算。查出某种写法平方级变慢，修完往 `gen_stress_workspace.py` 加一个文件把它锁住）。从上游移植修复时在 `FORK.md` 记一笔来源提交。
- 包名 `com.fixcode.intellij.lua`。新文件不加文件头；从上游 EmmyLua 派生、仍保留上游代码的文件保留原 Apache 版权头。持久化名字（`@State` 名、存储文件、插件 ID、语言 ID `Lua`、文件类型名 `lua`、运行配置和断点类型 ID）不改。

## MCP 工具规范

插件**自己起 MCP 服务**（`http://127.0.0.1:9330/mcp`，用户 2026-12-01 定：不再挂在 IDE 自带的 MCP 服务器上），让 Agent 调试和查找 Lua；工具逻辑在 `modules/debugger-mcp`，主插件只做适配。工具的形状**照 UEToVS 的 MCP**（`fixcode-h/UEToVS` 的 `docs/design/MCP.md`、`docs/design/VS-调试控制.md`、`src/UEToVS.Mcp/Tools/`），同一个 Agent 同时挂着 UEToVS 和 EmmyLua 时用法一致。加工具、改参数或返回前先读完本节。

### 命名

- 工具名 `lua_debug_<领域>`，snake_case。按领域合并成少数几个工具，用 `action` 区分动作（对应 UEToVS 的 `debug_session` / `debug_breakpoints` / `debug_inspect`），不为每个动作单开一个工具：工具多了 Agent 选不准，延迟加载工具说明时也更贵。
- 现有三个：
  - `lua_debug_session`：`status` / `configs`（运行配置）/ `launch`（按运行配置以 Debug 启动，也可 `debug=false` 只 Run）/ `targets` / `attach` / `stop` / `restart` / `pause` / `continue` / `step` / `wait` / `reload`（经 UELink 热重载 UE 里的 Lua，不需要会话）/ `help`（完整用法）
  - `lua_debug_breakpoints`：`list` / `add`（`file` + `line`，或 `function` 按函数名下断点，二选一）/ `remove` / `enable` / `clear`
  - `lua_debug_inspect`：`stack` / `vms` / `locals` / `eval` / `set`（改变量，按控制处理）/ `output` / `probes` / `profile` / `errors`（按位置聚合的 Lua 错误，含被 pcall 接住的）
- 代码查找类的工具不是调试工具，不叫 `lua_debug_*`，叫 `lua_code`：`search`（按名字找声明）/ `files`（按文件名或 require 路径找 .lua）/ `outline`（文件大纲）/ `references`（查引用）。看一处代码的叫 `lua_analyze`：`problems`（文件诊断，替代 IDE 自带 MCP 的 `get_file_problems`，Agent 改完 Lua 用它自查）/ `definition`（跳转定义）/ `info`（悬停：类型、签名、注释）。两个分开是因为面板的 find 按工具名接管 `lua_code`（Agent 经面板时看不到它），分析类动作不能跟着被藏（用户 2026-12-01）；`lua_code` 收到这三个动作时报错指向 `lua_analyze`。它替代 UEToVS 删掉的 `search_lua` / `search_lua_files` / `get_lua_outline`，参数和返回照它们的形状（字段名按本规范）。逻辑在 `modules/debugger-mcp` 的 `code/` 包（`LuaCodeTools`，经 `LuaCodeBackend` 取数据），IDE 侧 `lsp/EmmyLuaCodeBackend` 只调 emmylua_ls（documentSymbol、workspace/symbol、references、definition、hover、textDocument/diagnostic）和 IDE 的文件名索引，**不做语义分析**；只读，不弹确认。emmylua_ls 的 documentSymbol 是我们改过的（2026-12-22）：只看语法树、不推类型，按层级给（方法名带冒号、`detail` 是参数表或初值，函数里只列函数和表），形状变了要同步改 `FakeCodeBackend` 并跑 `LuaCodeRealServerTest`。被 `.emmyrc.json` 排除、太大没加载、没索引完的文件它不给结果，所以 `search` / `outline` 再按文本认行首的 `function a.b:c(`、`a.b = function(`、`a.b = …`、`local x = …` 补上（`LuaSymbols.textDeclarations`，只认这几种写法）；emmylua_ls 用不了时 `search` 整份按文本查并在 `note` 里说明。
- `lua_` 前缀是为了和 UEToVS 的 `debug_*`、面板的 `ue_*` 不撞名。工具名一旦发布就不改：Agent 和用户的提示词里写死了它。改名或删掉时，旧名字保留一版，调用时返回「改用哪个」的错误。
- Agent 同时挂着别的 MCP 服务（IDE 自带的、UEToVS、面板），所以前缀必须带 `lua_`。

### 参数

- 参数名 snake_case（`session_id`、`wait_ms`、`timeout_ms`、`hit_count`、`auto_continue`、`max_chars`）。
- 每个工具的 inputSchema 写 `additionalProperties: false`（未知参数也靠下一条拒绝，不依赖客户端校验），`action` 必填并给出 `enum`；每个参数的 description 用英文写清楚哪些 action 用它、默认值是多少（例：`"step: over (default) / into / out / toLine"`）。
- **未知参数直接报错**并列出合法的名字（`JsonArgs(raw, allowed)`）：拼错的过滤条件被悄悄忽略比报错更糟。例外：`projectPath`（JetBrains 工具的写法，Agent 习惯顺手传），所有工具经 `McpTool.hiddenArgs` 接受（schema 不写它，保持 snake_case）；插件的服务把请求头 `X-EmmyLua-Project`（安装时写进项目配置）转成它，`lua_code` 按它选项目。类型宽松：`"20"` 当整数、`"a, b"` 当字符串数组；超范围报错并写出范围。
- 行号从 1 开始；帧号 `frame` 从 0（栈顶）开始。
- 列表分页用 `limit` / `offset`（默认 30–50，最大 200）；日志类增量读取用 `cursor`，值是上次返回的 `next`。
- 会阻塞等待的动作给上限：`wait` 的 `timeout_ms` ≤ 120000（默认 30000），`step` 的 `wait_ms` 默认 10000、`pause` 默认 5000、`continue` 默认 0。
- 省略参数时按最可能的意思补：只有一个会话时 `session_id` 可省，多个会话但只有一个停着时用停着的那个；`vm` 省略时用停着的 VM。

### 返回

- 结果是**一个 text 内容块，内容是紧凑 JSON**（不缩进、不另写一份自然语言），字段名 camelCase。
- **默认值字段省略**：`false`、`null`、空数组、空字符串都不写，省 token（例：断点只有被禁用时才有 `disabled: true`，只有 Agent 下的才有 `byAgent: true`）。
- 列表用统一信封：`{count, offset, total?, hasMore, nextOffset?, truncated?, items}`；增量类：`{count, next, items}`。
- 值节点 `{n, t, v, c?, more?, ref?, err?}`：名字、类型、显示值、已展开的子项、没列出的子项数、继续展开用的引用、取值出错。
- 预算：默认约 4000 字，读结构的（栈、变量树）最多 12000 字；超出时截断、标 `truncated` 并给出 `nextOffset` / `next`，至少返回一项保证 Agent 能往下翻。日志类保留最新的。
- 会停下的动作（`pause` / `step` / `wait`）返回同一种事件结构：`event` = `break` / `probe` / `resumed` / `exited` / `timeout` / `idle` / `running`；`break` 时带 `location`、`source`（当前行 ±2）、8 帧 `stack` 和栈顶 `locals`，Agent 一般不用再调一次 `stack`。已经停着且这个客户端没看过的暂停，`wait` 马上返回。

- **等到结果再返回**（面板 ADR 0067 第 5 节）：emmylua_ls 在启动、在建索引时 `lua_code` 自己等（`LuaCodeTools.Timeouts.indexWaitMillis`，默认 60 秒）再返回，不让 Agent 隔几秒重试；一直不给结果的文件（被 `.emmyrc.json` 排除、不在工作区）连着几次没进展就认定不收，记住后跳过，只在没命中时在 `note` 里提一句。

### 错误

- 出错返回 `isError: true` + `{"error": "<code>", "message": "<中文说明>"}`。`message` 原样给用户和 Agent 看，要写清楚**怎么办**（例：「游戏已继续运行，引用失效：先 lua_debug_session action=wait 或 lua_debug_inspect action=stack 取新的。」）。
- 错误码（snake_case，加新的要在这里登记）：`invalid_argument`、`unknown_tool`、`engine_unavailable`、`no_session`、`no_vm`、`not_paused`、`stale_reference`、`permission_denied`、`eval_forbidden`、`not_supported`、`timeout`、`attach_failed`、`target_not_found`、`indexing`（emmylua_ls 正在启动或建索引，稍后重试；`lua_code` 用）、`cancelled`、`internal_error`。
- 参数错和权限拒绝是工具错误（`isError`），不是 JSON-RPC 协议错误；协议层的错误（方法不存在、JSON 解析失败、会话过期）由 `protocol/McpServer` 按 JSON-RPC 返回。

### 说明文字

- 每个工具的 description 用 `ToolGuide` 的固定结构（英文，给模型看）：`What` + `USE FIRST WHEN:` + `INSTEAD OF:` + `NOT FOR:` + 可选 `Results:`。不设字数上限（面板 ADR 0067，用户 2026-11-30），但只写 Agent 用得上的。`UseWhen` 写具体场景和典型调用顺序，`InsteadOf` 写它比通用办法（加 print、读代码猜）好在哪，`NotFor` 写不能做什么、该用什么。
- `title` 是英文显示名，`_meta.titles` 带 `{"zh", "en"}`，客户端按自己的界面语言选。
- `annotations`：只读工具 `readOnlyHint: true`；会结束进程或丢数据的 `destructiveHint: true`。
- initialize 回 `EmmyLuaDebugMcp.INSTRUCTIONS`（几行，很多客户端放进系统提示词）；调试循环写进 `lua_debug_session` 的说明（典型调用顺序），完整用法放 `EmmyLuaDebugMcp.GUIDE`（含 `lua_code` 一节），由 `lua_debug_session action=help` 返回。
- 单测会检查：三段结构齐全、参数名 snake_case（`LuaDebugToolsTest`、`LuaCodeToolsTest`）、`help` 能返回用法（`McpDispatcherTest`）。

### 权限

- 只读（`status`、`list`、`stack`、`locals`、`output`……，以及整个 `lua_code`）默认允许。
- 控制（断点增删改、继续、单步、暂停、结束会话、UE 热重载 `reload`）：每个调试会话**第一次**控制时在 IDE 里弹通知「允许一次 / 本次会话总是允许 / 拒绝」；拒绝或超时返回 `permission_denied`，说明里让 Agent 去问用户，不要重试。「撤销 Agent 控制」清掉所有授权。
- `attach`、`launch` 每次都确认；`restart` 按控制处理。
- `profile`（采样性能分析）按只读处理、不弹确认：它不暂停、不改变量、不改执行路径，和 `output` / `probes` 一样只观察；代价是采样期间 Lua 变慢（约 2 倍），所以限时（`duration_ms` ≤ 60000）并由 runtime 到点自动停，IDE 断开也会停。
- `eval` 默认 `mode=value_path`（只读变量路径）；`mode=lua` 执行任意 Lua，设置里「允许 Agent 执行任意 Lua 表达式」默认开启（2.5.2 起，用户 2026-11-17 定；用户可关），按控制处理（每个会话第一次弹确认）。runtime 侧的 `allowLuaEval` 也由引擎按设置下发，作为第二道保险。
- 服务只听 127.0.0.1，校验 `Host`（只认本机名，防 DNS 重绑定）和 `Origin`（有就必须是本机），配置里没有令牌。

### 传输和接入（和 UEToVS 的差别）

- UEToVS 用 stdio（每个 Agent 会话一个进程，读磁盘索引）。我们的调试状态（会话、断点、暂停）只在 IDE 进程里，所以服务开在 IDE 进程里：`modules/debugger-mcp` 的 `protocol/McpServer`（JSON-RPC：initialize / ping / tools/list / tools/call，resources、prompts 回空表）+ `http/McpHttpHost`（JDK `HttpServer`，Streamable HTTP，POST 回 `application/json`，GET 回 405，DELETE 结束会话，`Mcp-Session-Id` 头）。IDE 侧 `debug/mcp/LuaDebugMcpTools` 持有它，`LuaMcpServerStartup` 在打开第一个项目时起。
- **以前挂在 IDE 自带的 MCP 服务器上（2025.2–2026.11），2026-12-01 起不用了**（用户定）：IDE 的服务器每版接口都变（只能反射适配）、新版要令牌、默认把插件工具设成仅路由器（Agent 得经 `execute_tool` 转调），调用前还要先定项目，`lua_code` 一次查找常常要等好几秒。不要再加 `com.intellij.mcpServer` 依赖或反射适配。
- 端口：设置「EmmyLua 调试 → MCP 端口」（`LuaDebugSettings.mcpPort`，默认 9330）。被占时往后顺延（最多 10 个）。
- **多个 IDE**：每个 IDE 进程在 `~/.emmylua/mcp-instances/<pid>.json` 登记端口和打开的项目（`http/McpInstances`，进程没了的条目读时忽略并删掉）。请求头 `X-EmmyLua-Project` 指向的项目不在本进程而在别的 IDE 里时，`McpHttpHost` 把请求原样转过去（带 `X-EmmyLua-Forwarded` 防止来回转）。顺延到别的端口的 IDE 每 60 秒试一次挪回首选端口，所以项目配置一直写 9330。
- **给别的程序读的两份文件**（Agent 面板用它们显示 EmmyLua 装没装、开没开）：`~/.emmylua/mcp-plugin.json` = `{v, version, port, ide, at}`（`http/McpPluginFile`，服务起来时写，IDE 退出不删，表示「装过」；`port` 是写进 Agent 配置的首选端口，`at` 是 ISO 时间；写失败只记日志，不影响服务），`~/.emmylua/mcp-instances/<pid>.json` = `{pid, port, projects}`（进程还在就是「正开着」，`port` 是实际监听的）。读它们的程序不跟着插件升级，所以文件名、位置不改，字段只加不改（不改名、不删、不换类型）。
- **安装 MCP 到项目**（`LuaMcpInstallDialog` / `LuaMcpInstallPrompt`，安装器在 `modules/debugger-mcp` 的 `install/`）：把插件服务的地址写进项目里各 Agent 的配置，全组提交一份就能用。
  - 条目名 `emmylua`，地址 `http://127.0.0.1:<端口>/mcp`。安装时删掉旧条目（`McpInstaller.isLegacyEntry`）：旧版的 `emmylua-debug`，以及以前写的 IDE 自带 MCP 服务器那一项（条目名 `jetbrains` 或 IDE 产品名，且地址是本机的 `/sse` 或 `/stream`；指向别处的同名项不动）。
  - 安装位置：项目目录往上找版本管理根（`.git` 目录或文件、`.hg`、`.svn` 取连续最外层、`.plastic`、P4CONFIG 文件；都没有时问 `p4 info` 的 client root，包含项目才用）；找不到就往上找含 `.uproject` 的 UE 项目根，再没有用项目目录。版本管理根在 UE 项目里面（脚本目录单独成库）时以 UE 项目为准（`VcsRoot.installRoot`）。
  - 项目级配置（Claude Code、Cursor、VS Code、Gemini）在 `headers` 里写 `X-EmmyLua-Project` = 本项目目录，服务靠它选项目、Agent 不用传 `projectPath`；状态检查时这个头只要指向本机存在的目录就算装好（全组共用一份配置，别人的检出路径不同也不来回改），没有或目录不存在算过期。Codex 是用户级配置，不写。
  - 写入规则：只合并我们这一项（用户在这一项里加的其他字段保留），其余原样保留；带注释、尾逗号的 JSONC 按结构只改原文里我们那几项（`json/Jsonc`），注释和排版不动；解析不了的不写，给手动片段；跟随原文件的缩进和换行；临时文件原子替换。每个客户端一个 `McpClientConfigWriter`：Claude Code `.mcp.json`（`type: http` + `url`）、Cursor `.cursor/mcp.json`（`url`）、VS Code / Copilot `.vscode/mcp.json`（`servers`，`type` + `url`）、Gemini CLI `.gemini/settings.json`（`httpUrl`）、Codex 用户级 `~/.codex/config.toml`（`[mcp_servers.emmylua]` 的 `url`）。
  - 提示：项目打开后（项目里有 .lua 文件）和第一次启动 Lua 调试会话时检查；UE 项目打开时不单独弹，合进「EmmyLua 上手检查」的气泡（`onboarding/LuaOnboardingPrompt`，弹过后本次会话的 MCP 提示也不再弹），一个 IDE 会话每个项目最多弹一次，「不再提示」按项目记住（`LuaDebugProjectState.mcpPromptDismissed`）。服务没起来（端口全被占）时按钮打开「设置 → 工具 → EmmyLua 调试」换端口。入口还有「工具 → EmmyLua 调试 → 安装 MCP 到项目」和设置页「EmmyLua 调试」（显示本项目安装状态）。
- **中文名**：tools/list 带 `title` 和 `_meta.titles`（`{"zh", "en"}`），面板按 `_meta.titles.zh` 显示。
- **Lua 附加配置也接 Run 执行器**：`LuaDebugRunner` 收到 Run 时换成 Debug 执行器重新启动，所以运行按钮（和 IDE 自带 MCP 的 `execute_run_configuration`）也能开始 Lua 调试。
- 工具会阻塞（`wait` 最长 2 分钟、等用户确认），HTTP 服务用 32 个线程的线程池，一个请求占一个线程直到返回，所以等待类动作都有上限（见「参数」）。

### 日志

- 每次工具调用写一条 `mcp.tool.<工具名>`（参数摘要、耗时、客户端）；参数错 / 权限拒绝记 `.rejected`（Warn），内部异常 `.failed`（Error，带堆栈），非等待类超过 1 秒记 `.slow`。同时进调用记录，给调试窗口的「Agent」页显示。

### 测试

- 安装器（安装位置、各客户端格式、合并规则）用 `McpInstallerTest`。
- `modules/debugger-mcp` 不依赖 IntelliJ，工具层用 `FakeBackend`（假引擎）单测，分发器（参数校验、错误格式、日志、调用记录）用 `McpDispatcherTest`。改工具时同步改 `LuaDebugToolsTest`。
- `lua_code` 用 `FakeCodeBackend`（形状照 emmylua_ls 的真实回包）单测（`LuaCodeToolsTest`）；`LuaCodeRealServerTest` 用真的 emmylua_ls 跑一遍，只在环境变量 `EMMYLUA_LS` 指向可执行文件时运行（CI 的 verify 会设；以前没人跑，换到上游主干后 `lua_code` 认不出冒号方法两周没发现）。
- 服务（协议、会话、转发、Host / Origin 校验）用 `McpServerTest`，起真的 HTTP 服务在随机端口上测。
- 云端拉不下 IntelliJ SDK 时，可以只用 kotlinc 编这个模块跑单测；主插件交给 CI。
