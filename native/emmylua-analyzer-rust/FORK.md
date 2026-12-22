# 本仓库维护的 emmylua-analyzer-rust

EmmyLua 插件用的语言服务器 emmylua_ls 从这里的源码现编（`.github/workflows/emmylua-ls.yml`），不再下载上游的预编译版。

- 上游：<https://github.com/EmmyLuaLs/emmylua-analyzer-rust>，MIT 许可（见 `LICENSE`）。
- 基础：上游主干 `da8bf4c16e88656141d1b3669d2c821a272cee92`（2026-12-07）。这时上游最新的发布版是 0.25.1（2026-08-14），主干之后把分析引擎重写成了 `semantic_db`，还没发版。用户 2026-12-07 选了主干而不是 0.25.1。
- 导入提交只去掉了上游的 `.github`，并在 `.gitignore` 里放行 `crates/*/src/bin`。对导入提交 `git diff` 就是我们的全部补丁。

## 编译

```bash
.github/scripts/build-emmylua-ls.sh            # 本机平台，输出到 build/emmylua-ls/<平台>/
cd native/emmylua-analyzer-rust && cargo test -p emmylua_ls -p emmylua_code_analysis
```

## 我们的改动

每条写清楚改了什么、为什么；从上游挑来的写上游提交号，方便以后合并时对照。

| 改动 | 原因 |
| --- | --- |
| `Cargo.toml` 加 `[profile.release]`：`lto = "fat"`、`codegen-units = 1` | 上游用默认配置。整程序优化让分析快一些，二进制也小（emmylua_ls 26 MB → 16 MB 左右） |
| 建索引并行：`Vfs::insert_many` 用 rayon 并行解析（每个任务自己的 `NodeCache`），`update::rebuild_all_caches` 里按文件的步骤（facts、flow、module entry、exports、references）并行算、再顺序写回 | 上游整个工作区单线程建索引。9000 文件的 UE 风格工作区 20 秒 → 5.4 秒（4 核） |
| 成员索引瘦身（`semantic_db/index/members.rs`）：`OwnerMembers` 只留一份按源码顺序的 `entries`，id 查找表和按 key 的列表只给超过 16 个成员的桶建；跨工作区汇总缓存只存两个以上工作区都有的 owner | 上游每个成员在每个桶里存约 5 份，汇总缓存再存一份。这一步 5.6 秒、2.2 GB → 2.1 秒、1.2 GB |
| 成员索引的「全部成员」列表（`OwnerMembers::all`）第一次查询时才建 | 大多数桶从来不整个列出，先建好等于成员索引再多一份。约省 0.15 GB |
| `FileFacts` 建完后 `shrink_to_fit`；按「owner + 名字」的成员表只给超过 16 个成员的 owner 建，小 owner 直接扫；去掉只给 `field_members_of_type` 用的 `field_member_by_type_name` | facts 是内存大头（9000 文件约 1.9 GB），这几项省约 0.2 GB |
| `rebuild_all_caches` 各步骤耗时记 info 日志（100 个文件以上） | 方便看大工作区慢在哪 |
| emmylua_ls `AnalysisState` 加后台池（`run_background_blocking`，一半核心），全工作区诊断用它 | 上游诊断和编辑器请求共用一个池，诊断时高亮、悬停要排在后面 |
| `table_metatable_index_info` 限制元表链深度（16） | 元表自己当自己的元表（`setmetatable(mt, mt)`）时它和 `member_info` 互相递归到栈溢出，整个进程直接退出、编辑器里高亮全没；kong 的源码能复现 |
| `emmylua_ls` 主程序：运行时和阻塞线程栈 16 MB；`run_ls` 返回后直接 `process::exit` | 栈溢出捕获不了，只能给余量；tokio 运行时析构会等还在跑的阻塞任务，退出时进程挂着直到 IDE 杀掉 |
| 加载工作区期间：`$/cancelRequest` 直接回复排队中的请求（`ServerMessageProcessor::cancel_pending`）、`shutdown` 马上处理；`run_ls` 等写线程最多 2 秒 | 上游把加载期间的请求全排队，编辑器早就放弃的请求在加载完后照样算一遍；加载中关停要等加载完（9000 文件 46 秒，现在 2 秒） |
| 重新加载工作区（配置、库变更）后发 `workspace/semanticTokens/refresh`、`inlayHint/refresh`、`codeLens/refresh`（客户端支持时） | 编辑器只在自己的文本改了才重新要，配置一改高亮还是旧的 |
| 误报：`unnecessary-if` 跳过读取未标注的表构造字段（`local s = { busy = false }` 的 `s.busy`） | 上游让表字段保留字面量类型，别处的 `s.busy = true` 不合进来，`if s.busy` 处处报「恒假」 |
| 循环：读取点所在或之前的循环里有对该变量的赋值时，把读到的字面量类型放宽（`false`→`boolean`、`0`→`integer`，只有 `nil` 时给 `any`）（`semantic_model/flow.rs` 的 `written_on_later_iteration`） | 上游值推断只走循环入口边，回边和出口只给写检查用：`found = false` 在循环里赋 `true`，循环里和循环后都还是 `false`，`while n < 10 do if n > 5` 也报恒假。改了两个把旧行为写死的上游测试 |
| `unknown and x` 的类型从 `nil` 改成 `nil` 或 `x` 的联合（`binary_type`、`logical_binary_type`） | 未标注的参数是 unknown，`if word and not full` 被推成 `nil` 报恒假 |
| 函数返回类型：有 `return` 的值推不出类型时整体返回 unknown（`query::signature_returns`、`closure_return_type_with_env`） | 上游丢掉推不出的那条，只剩「走到末尾返回空」，`for _, v in ipairs(t) do return v end` 的函数被当成只返回 nil |
| 表字面量的整数动态下标：合并计算键（`t[i + 1] = v`）存的值；绑定到变量的空表（`local seen = {}`）读不存在的键给 unknown | 上游只看字面量整数键，循环里填的表读出来恒为 nil |
| 增量更新：比较新旧导出时，别名只比较指向的模块文件（`query::changed_keys`），不比较带源码位置的声明 id | 上游任何一处编辑都让位置偏移、算成导出变了：koreader 改 `uimanager.lua` 一次刷新 238 个依赖文件，每次按键约 300ms |
| 增量更新：依赖文件的引用表超过 8 个时用 rayon 并行重建（`update::refresh_dependent_references`） | 被很多文件引用的模块改了导出，串行重建要几百毫秒；4 核上 300ms → 115ms |
| 更新队列合并同一文件连续的 `didChange`（`update_queue.rs`，全量同步只留最后一份） | 快速输入时每个按键都排一次重建，后面的请求等前面已经过时的结果 |
| 诊断：同一个诊断码、同一个范围只报一次（`CheckContext::reported`） | `undefined-field` 被 `undefined_field` 和 `check_export` 各报一次 |
| 误报：`need-check-nil` 跳过 `a.b` 名字下标、成员根本没解析出来、类型只是 `nil` 的情况（`is_missing_member`） | 原型写法 `setmetatable(o, self); self.__index = self` 下 `Container:new{}` 报「可能为 nil」；缺成员已由 `undefined-field` 报。koreader 4329 → 1220 |
| 增量更新：一次编辑要刷新 16 个以上依赖文件的引用表时先记下（`stale_references`），队列空闲 400ms 后或查引用、重命名、代码透镜、调用层级之前再补齐（`set_defer_dependent_references`，只有语言服务器打开） | 引用表只给这几类请求用；在被很多文件引用的模块里打字，每个按键都要重建几百个文件的引用表。koreader `uimanager.lua` 每次按键 145ms → 10ms，停手后补齐约 120ms |
| 崩溃：自引用的 alias（`---@alias R R|nil`、`---@alias A B|nil` + `---@alias B A|string`）展开时无限递归，栈溢出、整个进程退出（`undefined_field::is_valid_member` 加深度上限；`flow::filter_type_by_primitive` / `filter_type_by_member_truthiness` 记正在展开的 alias） | 用户「诊断工作区」时 emmylua_ls 反复崩溃重启 |
| 崩溃定位：各线程记下正在分析的文件（`crash_context`，解析、facts、flow、导出、引用、`semantic_model`），Windows 上栈溢出时先把它写到 stderr（`bin/emmylua_ls.rs` 的 `overflow_report`）；tokio 和 rayon 线程栈都给 64MB | 栈溢出只打印线程名，用户项目反复崩、看不出是哪个文件；插件把 stderr 记进 idea.log |
| 栈预算：分析引擎的核心递归入口（`type_of_expr_cached`、`type_of_decl_at_impl`、`type_of_member`、`member_info`、`alias_target`、`query::expr_type` / `decl_type` / `member_type`、`redefined_local::check_scope`）先查 `crash_context::stack_exhausted()`，本线程栈用量超过预算就放弃这一层（未知类型），日志记一次文件名；语言服务器预算 48MB（栈 64MB），其他 1.5MB | 用户项目里的无限递归（具体写法没拿到）64MB 栈也溢出、整个进程退出；按栈用量兜底，不再一个个追递归路径。koreader 诊断结果不变 |
| 日志：每个工作区目录加载的文件数、大小、最大文件、耗时；诊断工作区的文件数、线程数、总耗时、问题数，超过 2 秒的文件记名字 | 用户反馈问题时从日志就能看出项目规模和慢在哪 |
| 性能：`written_on_later_iteration`（上面「循环里的写」那条）按声明缓存「最早的写循环起点」（`SemanticLocalCache.loop_write_start`） | 原来每次读都对每个赋值做一次 `token_at_offset`，同一个局部变量 N 次赋值的文件是 N³：2000 行 `a = a + i` 超过 60 秒，现在 0.1 秒 |
| 性能：`await_in_sync` 的 `local_alias_callable_candidates` 先问流程树这个局部变量有没有被重新赋值，没有就不扫整个文件 | 原来每个调用都遍历一遍文件的全部赋值语句；kong 上这项检查 4.4 秒 → 1.6 秒 |
| 性能：`facts.rs`、`flow.rs`、`infer/vm.rs` 的 `HashMap` / `HashSet` 从 std（SipHash）换成 hashbrown | 每文件事实表查得很频繁；kong 整体诊断 19.5 秒 → 15.6 秒，输出逐行一致 |
| 误报：没写 `runtime.version`（`LuaLatest`）时语法仍按 5.5 解析，但默认开启的检查按 5.4 算（`CheckConfig::new`），`iter-variable-reassign` 只在明确选 Lua 5.5 时默认开 | 5.4 里给 `for` 变量赋值是合法的，原来有 `.emmyrc.json` 但没写版本的项目会被报错误 |
| 崩溃：`signature_and_param_index_of_decl` 对方法的隐式 `self` 直接返回 None；`closure_param_vm` 加防重入（`closure_param_in_progress`）和栈预算检查 | 方法里 `self:Load(function(self) ... end)`：隐式 `self` 不在任何参数表里，按名字兜底时匹配到回调的显式 `self` 参数，而回调参数的类型又要算外层这次调用，`InferVm::run` ↔ `closure_param_vm` 无限递归（这条路不经过栈预算的入口）。用户文件 `c_UMG_Achievement_List_Main.lua` 单文件就崩；回归测试 `callback_with_explicit_self_inside_method` |
| 性能：`merge_types` 只记下出现了哪几种会吸收别人的基础类型，不再两两比较；条件节点对某个声明的收窄结果按（流程节点，声明）缓存（`guard_narrowing`，只存完整结果） | 长 `if ... elseif ...` 链：2000 个分支 7.6 秒 → 2.1 秒；三个开源项目诊断结果不变 |
| 启动：`load_workspace_files` 用 rayon 并行读文件（现在目录也并行遍历，见下面「多线程」几行） | 用户项目（Windows，3 万个声明文件 + 9200 个脚本）启动 18 秒里 14.4 秒在逐个读文件 |
| 内存：语法树（`FileData.tree`）和流程图（`FileCache.flow`）改成 `OnceLock`，用到时由文本和事实表重建；全量建索引不再预先建流程图。`EmmyLuaAnalysis::release_file_caches` 释放它们，语言服务器在建完索引后、诊断工作区每 2000 个文件、诊断结束时调用；`set_memory_released_hook` 让主程序对各 rayon 线程调 `mi_collect`，把内存还给系统 | 两者合计约占常驻内存三成，且只在分析某个文件时才用得上。kong 建完索引 556 MB → 415 MB；UE 样例（9000 文件）语言服务器 6.5 GB → 5.2 GB。回归测试 `test_released_file_caches_are_rebuilt_on_demand` |
| 内存：事实表里的「使用点」（`FileUses`：每个名字、每个索引表达式的 `name_uses` / `member_uses` 和它们的查找表）改成 `OnceLock`，和语法树一起由 `release_file_caches` 释放，用到时由文本重建（`FactsBuilder::build_uses`，只走语法树、不做后处理；分析本文件前 `prepare_file_uses` 直接用已有的语法树）。释放时再把新建的事实表和导出表原样复制一遍（`compact_file_caches`，每个文件只做一次，并行） | 使用点约占事实表一半，只在分析该文件自己的代码时读。建索引时常驻数据和临时表交错分配，释放后空不出整页，复制一遍让常驻数据挨在一起、旧页还给系统。kong 建完索引 415 MB → 约 347 MB；三个语料库诊断逐条一致，全量检查用时不变。回归测试同上 |
| 内存：成员定义位置不再存表（`FileReferences.member_defs` 和工作区引用索引里的同名表删掉，`member_definition_ranges` 由成员 id 的文件和键范围直接给出）；`OwnerMembers` 的两张查找表收进 `Option<Box<BucketLookup>>`（桶 128 → 56 字节，绝大多数桶很小、没有查找表）；`MemberExport.path_key` 改成 `Option<Box<_>>`（240 → 176 字节，只有百分之几的成员有）；批量加载后 `compact_file_caches` 把成员索引也复制整理一遍 | kong 建完索引 347 MB → 约 296 MB，诊断逐条一致。依赖索引的小集合、`Decl` / `Member` 的稀有字段也能压，但各不到 1%，没动 |
| 内存：工作区文件的使用点留到第一次分析过才释放（`FileCache.analysed`；库文件和已分析过的照旧随 `release_file_caches` 释放），释放过使用点的文件再整理一次；工作区诊断结束时 `release_all_file_caches` 全部释放并整理。`emmy.memoryUsage` 读进程占用前先让分配器归还空页（`return_freed_memory`） | 整个工作区诊断时每个文件都要用一次使用点，建完索引就全放掉会让诊断多建一遍（慢 3–5%）；留到用过再放，速度持平。真语言服务器跑 kong 并诊断完工作区后，进程占用 v2.6.25 约 540 MB → 约 410–435 MB（数据本身约 200 MB，其余是分配器在各线程留的空页，原来就有） |
| 内存：整理（`compact_file_caches`）只在建完索引和工作区诊断结束（`release_all_file_caches`）时做，诊断中途只释放不整理；复制事实表时使用点原样带过去不复制（`FileFacts::compacted`）；诊断结束时一并释放成员索引里按需建的整桶列表（`release_lists`，用到再建）。`set_memory_released_hook` 的钩子改成只回收调用它的线程，由分析库在各工作线程上各跑一次 | 按分配记录（dhat，只记诊断期间的分配）查出来的：诊断后还活着的几乎全是中途整理的复制品，它们落在诊断临时表之间，把页钉住。kong：小程序里诊断后 348 → 约 290 MB；真语言服务器诊断后约 360–417 MB（波动大）。剩下的差距来自诊断期间语法树攒到峰值约 590 MB（`RELEASE_EVERY` = 2000 个文件才放一次）后一次释放留下的碎片；放得更勤（100–400）峰值能到 480–530 MB，但诊断慢 10–20%，没采用。把常驻数据的复制放到专用线程（分配器按线程分页）试过，反而变差：引用表等没搬过去的常驻数据还占着旧页，旧页的空洞没人再用；要做得把全部常驻结构一起搬 |
| 内存：整理时的复制改从专用的 mimalloc 堆分配（`set_resident_allocator`：主程序的全局分配器按线程标志切到 `mi_heap_new` 建的堆，`semantic_db::memory::resident` 包住复制；环境变量 `EMMYLUA_NO_RESIDENT_HEAP` 可关掉）；整理分 8 批，每批后归还空页（`return_freed_memory`），并先释放语法树；批量整理时引用表（和工作区引用索引共享的 `Arc`，按 `ptr_eq` 两边一起换）、依赖索引、各工作区索引、文件文本和行索引（事实表使用点源码里共享的那份一起换，`relink_text`）也复制一遍，各部分并行 | 分配器先填半满页的空位，复制品落进建索引时留下的旧页，旧页就还不回去；每个文件几 KB 的文本也各钉一页。专用堆让复制品挨在新页里，旧页整页空出。UE 样例（8500 文件，不诊断工作区）空闲占用 1668 → 1418 MB，峰值不变，加载用时持平（整理约 1 秒，在加载后），kong / koreader / apisix 诊断逐条一致 |
| 内存：事实表的十几张查找表（按 id、取值语法、归属、名字找声明 / 成员 / 签名）从 `HashMap<键, usize>` / `HashMap<键, Vec<usize>>` 改成 `semantic_db::position_index::PositionIndex`：开放寻址，每格只存键的 32 位哈希和元素位置，查时比较元素本身；只要一个结果的表建表时就按原来 `collect`（后写为准）或 `or_insert`（先写为准）去重，查到即停。`(归属, 名字)` 表改成对所有直接成员都建（原来只给 16 个以上的归属建），结果和过滤一样。可见声明按名字的表改成一个按（名字哈希, 可见起点）排序的数组。作用域里的声明改存在 `decls` 里的序号（`ScopeChild::Decl(u32)`）。成员索引不再按文件存清单（`by_file` 等），删文件时由该文件加入时的导出表推出要删的项（`remove_file(&FileExports)`，测试 `member_index_tests` 对比改文件、删文件后的索引和重建的一样）；桶里每条只存成员 id 和键，`MemberRef` 用到时由它们拼出（文件在 id 里，名字就是键） | 哈希表每项连键带空槽约 70 字节，键本来就是元素自己的字段。UE 样例（8500 文件）事实表 468 → 324 MB，成员索引 271 → 157 MB，空闲占用 1418 → 1124 MB；加载略快；kong / koreader / apisix 诊断逐条一致，全量检查和 dev 交替各跑 6 轮取最快一次相差 1% 以内 |
| 加载完工作区后发一次 `refresh_editor_views`（`workspace/semanticTokens/refresh` 等）；`AnalysisState` 记下打开的文件（didOpen / didClose），释放缓存时保留它们；环境变量 `EMMYLUA_WORKSPACE_DIAGNOSTICS=0` 时不做加载后、重载后的整遍工作区诊断（`add_workspace_diagnostic_task` 直接返回），加载完就 `release_all_file_caches` | IntelliJ 随项目恢复的编辑器在加载期间要高亮，大工作区上那次请求超时后不再要，函数调用一直没颜色；切回打开的文件时它的语法树、流程图已被释放，重建让高亮慢一拍。整遍诊断由插件设置决定，默认关（kong 峰值 590 → 400 MB） |
| 内存报告：`workspace/executeCommand` 的 `emmy.memoryUsage` 返回进程占用（mimalloc 的 `mi_process_info`，Linux 上常驻读 `/proc/self/statm`）和 `EmmyLuaAnalysis::memory_report`（`semantic_db/memory.rs`：各数据结构、各工作区、占用最多的 100 个文件）。大小是实测的：`emmylua_ls` 的全局分配器包了一层 `CountingAlloc`，只在出报告期间按线程累计分配字节数，一个结构的大小就是复制它时分配了多少（大索引逐项复制，不整份复制）；`Arc` 共享的内容不重复计，语法树按源码大小 ×7 估算 | 给 IDE 的「EmmyLua 内存占用」窗口用，也方便以后定位内存大头。平时不计数，只多一次原子读。kong 上出一份报告 0.1 秒 |
| 日志：`rebuild caches` 各阶段带上常驻内存（Linux） | 量内存分布用 |
| `workspace/executeCommand` 的 `emmy.ping`：不带参数时主循环收到就回 `{"alive": true, "loading": 是否在加载}`（`main_loop_ping`，加载期间也不排队、不拿分析锁）；带 `{"analysis": true}` 时作为普通请求拿一次分析读锁再回。日志文件启动时不再清空，上一次的改名为 `<名字>.prev.log`（`logger/mod.rs`） | IDE 回到前台时用它判断服务器是死了、在加载还是卡住（插件 `lsp/EmmyLuaServerRecovery`）；崩溃后插件自动重启，原来一重启就把崩溃前的日志清掉了。见 `docs/design/lsp-lifecycle.md` |
| `emmylua_check`：环境变量 `EMMYLUA_CHECK_RELEASE_CACHES=1` 时建完索引先 `release_all_file_caches`，检查时语法树、流程图、使用点都由文本重建；`examples/regression_bench.rs` 按 `.emmyrc.json` 加载工作区，输出加载、空闲内存、编辑延迟、整遍诊断的 JSON | 回归把关（`tools/regression`）：每次改动对三个开源项目和生成的 UE 项目逐条对比诊断（两种方式都要和基线一样）、性能对基线卡门槛 |
| 工作区文件按名字排序再读（`vfs/loader.rs`）：原来按目录的物理顺序，不同文件系统顺序不同，几个文件给同一个全局变量赋值时谁说了算跟着变，同一份代码在不同机器上诊断不一样（kong 的 `ngx` 相关 unnecessary-if、param-type-mismatch 差十几条）。排序后各机器一致，回归基线才能在 CI 上对上。 | `crates/emmylua_code_analysis/src/vfs/loader.rs` |
| `examples/load_workspace.rs` | 量冷启动：`cargo run --release -p emmylua_code_analysis --example load_workspace -- <目录>` |
| `examples/edit_file.rs` | 量编辑延迟：`cargo run --release -p emmylua_code_analysis --example edit_file -- <目录> <相对路径> [次数]`，每次在第 1 行后插一行再增量更新 |
| 成员解析：前缀类型是含 `nil` 的联合（`---@field X T|nil`、`T?`）时去掉 `nil` 再找成员（`resolve_member_impl` 的 `without_nil_component`；只剩 `nil` 时不变） | 上游只认单个命名类型，`self.X:Method()` 跳转、悬停、方法高亮全失效（补全本来就行）；对 nil 取成员本身是错，由 `need-check-nil` 报（下一条起默认关闭）。kong / koreader 诊断逐条一致。回归测试 `*_nil_union_field` |
| `need-check-nil` 默认关闭（`is_code_default_enable`），要用时在 `.emmyrc.json` 的 `diagnostics.enables` 里加；上游测试经 `test_lib::test_emmyrc` 照旧开着它跑 | 用户 2026-12-11 定：`---@field X T|nil` 是「以后再赋值」的常见写法，每处 `self.X:Method()` 都报「可能为 nil」是噪音 |
| 成员解析：前缀推出来是 unknown 时回退到它解析到的字段的声明类型（`declared_member_type`） | `if self.X == nil then return end` 之后，`self.X:Method()` 里 `self.X` 的流程收窄会回到这次成员解析，重入得到 unknown，判空后的调用全都跳不过去。kong / koreader 诊断逐条一致。回归测试 `test_goto_method_after_nil_guard_variants` |
| `EMMYLUA_WORKSPACE_DIAGNOSTICS=0` 时不声明 `workspaceDiagnostics`，客户端照样来要 `workspace/diagnostic` 就一直挂着到它取消；打开文件时文本和索引里的一样就不更新（`process_did_open_text_document`）；读磁盘文件时 `\r\n` 换成 `\n`（`read_file_with_encoding`） | LSP4IJ 0.30 只要服务器声明了就主动拉工作区诊断，插件关着「诊断整个工作区」也照样整遍诊断（启动时、每次保存后）。更新要拿写锁，得等所有还在跑的请求（正在诊断的文件、打开着的大文件的诊断）做完，之后的着色请求又排在更新后面：小文件打开后 2–7 秒才有函数颜色。IntelliJ 发来的文本是 `\n` 换行，磁盘上 `\r\n` 的文件原来永远对不上。样例里先开一个诊断要 4 秒的文件再开小文件，着色 4.7–5.7 秒 → 1–40 毫秒；新旧版本对 CRLF 工作区的着色、诊断、大纲、跳转、引用、悬停逐条一致 |
| `textDocument/semanticTokens/full`：同一文件的请求排队、没有写入时共用上一次的结果（`AnalysisState::revision` 每次写入加一，结果按它存），不再由新请求取消旧请求；处理前先等更新队列里已收到的改动生效（`wait_for_queued_updates`，入队统一走 `ServerContextSnapshot::queue_update`）。`EMMYLUA_LOG_REQUESTS=1` 时日志记每个请求的进出和更新队列各项的用时（毫秒时间戳） | 上游 `RequestManager::begin` 让新请求把同一文件还在算的旧请求取消掉、回 `-32800` 错误：编辑器在上一遍高亮还没回来时再要一次（刷新、第二遍高亮），先发的那次拿到错误，文件上的语义颜色被清掉，等下一次才回来（「有颜色、变灰、又有了」）；重复的请求每次都从头算。请求和更新队列是两条路，紧跟 didChange 的请求可能先被处理、拿到改动前的结果。日志开关是排查打开文件着色时间线用的 |
| 所有请求（`workspace/executeCommand` 和 `workspace/diagnostic` 除外）处理前先等更新队列里已收到的改动生效（`request_handler::waits_for_queued_updates`，等的时候客户端取消就回取消），原来只有 `semanticTokens/full` 等 | 改动由更新队列在自己的任务里应用，紧跟 `didChange` 的请求会拿改动前的文本算。LSP4IJ 按文件的修改戳缓存结果，这份旧结果被当成新文本的，之后不再改就一直不重新要：版本管理回退这类大改动更新慢，参数提示（`var0:`、`fmt:`）停在旧文本的位置上，直到下一次编辑。复现：3000 个函数的文件，`didChange` 后马上要 `inlayHint`，原来返回旧文本的位置 |
| 重写（2026-12-22，以下各行）：引用表（`index/references.rs`）从几层哈希表改成按键排好序的扁平数组，依赖键只存哈希；只有本文件能看到的引用不进工作区引用索引 | UE 样例（19295 个文件）空闲 1312 → 982 MB，峰值 2230 → 1879 MB，加载 3.2 → 2.4 秒 |
| 成员索引（`index/members.rs`）只存跨文件能看到的成员，局部变量和表字面量的成员现查所在文件的事实表；导出表不再常驻，用时从事实表算（`exports.rs`），删文件、比较新旧导出都走它 | 导出表和成员索引是事实表的第二、第三份拷贝。空闲 982 → 703 MB，峰值 1879 → 1423 MB |
| 事实表瘦身：`Decl` / `Member` / `Signature` 不存能由文件和位置算出来的标识，少见的字段收进 `extras: Option<Box<..>>`，签名文档的列表用 `ThinVec`（新依赖 `thin-vec`）；作用域并进 `FileUses`，和使用点一起按需重建 | 空闲 703 → 约 500 MB，峰值 1423 → 约 1150 MB |
| 查找表：一个键多个位置用 `MultiIndex`（同键的位置连着放），按起点找用 `StartIndex`；三十来处「每个元素从头扫一遍声明 / 成员 / 签名」改成查表；建事实表时已经结束的作用域里的同名声明不再走 | 开放寻址表里一个键有几千条时要逐个越过，几千个方法的文件是平方级。3000 个方法的类文件 40 秒以上 → 1 秒 |
| 没写返回注解的函数互相调用：语义层和结构层都用 `CycleMemo` 共享结果，有环时只在这次提问内共享 | 原来把调用图的每条路径都重新推断一遍，十来个方法就要几分钟 |
| 诊断检查共用一次语法树遍历，每个检查只登记自己关心的节点种类；`await_in_sync` 不再为每个调用扫文件 | 四十来个检查各走一遍整棵树。kong 整遍诊断约快 27% |
| 补全：全局名字、自动 require 先比对名字，匹配上的才推类型、取模块路径；删掉早已不编译的旧补全代码 | 每次补全都把几万个全局的类型推一遍 |
| 流程回溯（`semantic_model/flow.rs`）：`FlowTree::skip_statements` 跳过和变量无关的普通语句；有判断条件的读取也用、也填「空路径」的缓存（变量自己的类型还没算完时不填，那时读到的是未知）；同一字段路径的读取共用一份回溯（`flow/shared_access.rs`，有局部变量能指到这条路径时不共用） | 每次读都走回函数开头。5000 个全局常量 5.5 → 0.35 秒，同一字段判空 1000 次 13 → 0.15 秒，连续 4000 个 `if` 12 → 0.6 秒。单测 `flow_read_memo_tests` 按回溯步数卡线性 |
| 链式调用：`InferVm` 把算完的调用记下来（`KnownCalls`，算的时候读到没算完的东西就不记），后一节直接用前一节的结果 | 每一节都从链头重新算。1000 节 6 → 0.15 秒 |
| 成员按任意键查表（`members_of_owner_key`，整数键以前要扫整张表）；联合类型逐个并入用 `UnionFold`，不再每次复制整个联合 | 4000 行数字下标的导表遍历 21.5 → 0.5 秒 |
| 线程栈统一由 `crash_context::set_up_analysis_threads` 设，`emmylua_check` 和 `regression_bench` 也用 64 MB 栈 | 检查工具以前栈小、深的推断提前放弃，结果和语言服务器不一样 |
| 字段先写 `nil`、别处再赋值（`self.timer = nil` … `self.timer = NewTimer()`）：没有注解的字段把其他写入的类型并进来，读到的不再只是 `nil`；前缀是「类 \| 表字面量」的联合时，表字面量上没有的成员到类上找 | 面向对象的 Lua 里字段几乎都在构造函数里先置空。kong / koreader / apisix 的误报共少约 100 条 |
| 同一字段在很多方法里反复赋值：按（类型，键）缓存成员（`member_infos_with_key`、`CallableMembersKey`），联合没变时不重建 | 上一条要看字段的所有写入，2000 个方法的类是平方级。10 → 1.2 秒，每次赋不同的表 15 → 3 秒 |
| 多线程：跨文件查找统一走 `SemanticDatabase::search_files` / `search_files_with`（先按文本里有没有这个词筛文件，再用 rayon 一起查，结果按文件顺序）；查引用、重命名、找实现、工作区符号、派生类图标、文件改名、自动 require 补全都改用它，光标高亮只看当前文件 | 原来要么单线程把每个文件重新解析一遍，要么每个文件开一个系统线程。UE 样例（19295 个文件）：查局部变量引用 7.9 秒 → 几毫秒，工作区符号 4.9 → 0.02 秒，找实现 3.7 → 0.02 秒 |
| 多线程：类型、成员、声明、弃用几个工作区索引同时建，成员按文件分到各核整理、按文件顺序合并；引用索引的两半同时建；目录并行遍历（`vfs/loader.rs` 的 `Walk`，顺序和单线程先序遍历一样，软链接成环会停）；准备插入的行索引并行算；`emmylua_check` 按批并行诊断、按顺序输出（带 `--profile` 时仍逐个查） | 19295 个文件：工作区索引 270 → 70 毫秒，遍历加读文件 177 → 145 毫秒，内存不变 |
| 查找重新解析出来的语法树超过 2 MB 源码时，10 秒后释放一次（`release_rebuilt_trees_later`；诊断整个工作区时由诊断自己释放） | 原来查一次引用就多占几百 MB，不再还 |
| 查引用、重命名成员：同一字段的所有声明（`@field`、`T.x =`、各文件里的 `self.x =`）算一个（`declarations_of_member`）；除了引用索引按名字认得的，再按类型解析文本里用到这个名字的地方（`member_uses_in`）；`require("ui/uimanager")` 这种写法按模块解析；`self.x = Mgr:get()` 不再当成 `Mgr` 的别名。重命名改全工程（库文件不动），别的表的同名字段不动 | 引用索引只认 `self`、类名这类接收者，`---@param w Window` 的 `w:show()` 查不到；重命名成员只改声明所在的文件，还会顺手改掉同名的别的字段。koreader 的 `UIManager:show` 重命名 4 → 1085 处 |
| `textDocument/documentSymbol` 重写：只看语法树、不推类型，表的字段、函数里的函数按层级放；方法名带冒号（`M:Show`）、种类是 Method，`detail` 是参数表或初值；`M.x = …` 也列；函数里的普通局部变量、数据表的 `[1] = …` 行不列 | 上游主干给的是一整层平铺的：冒号方法写成 `M.Show`、没有参数、局部函数列两遍、每个局部变量都推一次类型。插件的 `lua_code`（Agent 找代码）第一次要问遍所有文件，9000 个文件 6.9 → 约 4 秒，还把函数里的局部变量当成文件的声明 |
| 类型层次（`textDocument/prepareTypeHierarchy`、`typeHierarchy/supertypes`、`typeHierarchy/subtypes`，`handlers/type_hierarchy`）：光标在类名、变量、方法名或方法体里都认得是哪个类；子类用 `search_files_with(&["@class", 类名])` 找。能力 `typeHierarchyProvider` 直接写进 JSON（`lsp_types` 没有这个字段） | 上游没有，IDE 的「类型层次」菜单点开是空的。1.9 万个文件里列 3949 个子类 85 毫秒 |
| 调用层次重写（`handlers/call_hierarchy`）：加 `outgoingCalls`（它调用了谁）；`incomingCalls` 按调用它的函数合并、不含定义自己；函数写成 `M.f = function`、`local f = function`、表字段都认得名字 | 上游只有「谁调用了它」，同一个函数调几次就列几行，还把定义那一行算进去，匿名函数写法找不到外层函数 |
| 代码透镜的「N usages」和查引用用同一份结果（`usage_ranges`）；为了快，`self.name` 所在文件里的类自己都有这个成员时不再解析（`self_has_its_own`） | 只用引用索引时比查引用少：koreader 的 `UIManager:show` 实际有 1083 处。UE 样例首屏约 40 毫秒 |
| 文件改名后更新 `require` 重写（`did_rename_files`）：按模块路径的段匹配，保留引号、`/` 或 `.` 写法和工作区以下的前缀；改目录名展开成里面的文件；只看工作区里的 Lua 文件 | 上游按结尾匹配，会误改尾名相同的别的模块、把引号和斜杠写法换掉，改目录名不生效，还把非 Lua 文件加进索引 |
| 和客户端的收发自己写（`server/transport.rs`，不用 `lsp_server::Connection`）：回包在处理请求的线程上直接写成 JSON 文本，写线程只管发 | `lsp_server` 先建一棵 `serde_json::Value` 树，再到写线程上转成文本、释放。查 12.8 万处引用时这棵树约 300 MB，跨线程释放后大多不还给系统：用完空闲 861 → 541 MB，峰值 1180 → 858 MB |
| 按模板字符串补全类名（`` `T` ``）不再逐个比对去重 | 类有几万个时是平方级 |
| 回归把关加 `stress` 语料（`tools/regression/gen_stress_workspace.py`，12 种极端写法），`regression_bench` 多量一份和 emmylua 无关的固定计算（`calibrate_ms`），时间按它折算 | 上面这些平方级在正常项目里看不出来；GitHub 的机器快慢能差近一倍，慢机器会误报 |

真实代码上的效果（`emmylua_check`，`unnecessary-if` 条数）：koreader 1818 → 595，apisix 947 → 330；`need-check-nil` 也少了约 1000 条（kong）。剩下的多是返回字面量的桩函数（`isAndroid = function() return false end`，子类运行时覆盖）这类类型上说得通的情况。

插件启动 emmylua_ls 时设 `MIMALLOC_PURGE_DELAY=0`（`EmmyLuaServerConnection`，用户自己设了就不动）：建索引的临时内存马上还给系统，常驻少约 0.45 GB。

内存（生成的 UE 样例，9000 个脚本 + 1 万个声明文件，建完索引后空闲）：最初导入的主干约 8.4 GB，换数据结构和按需重建之后约 500 MB，整遍诊断时最高约 1150 MB。

## 跟进上游

上游发新版时，看它修了什么：单个修复按提交挑过来；要整体合并时，把上游新版本原样导入一个临时分支，再把上表的改动逐条重放。
