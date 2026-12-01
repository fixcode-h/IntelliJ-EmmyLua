# 让 Agent 调试 Lua（MCP）

插件自己起一个 MCP 服务（**`http://127.0.0.1:9330/mcp`**，Streamable HTTP，只听本机），给 Claude Code、Cursor、VS Code（Copilot）、Gemini CLI、Codex 等 Agent 用：调试 Lua（下断点、等暂停、看栈和变量、单步、采样性能），以及查 Lua 代码（找声明、跳转、看类型、查引用、检查改完有没有写错）。

2026-12-01 起不再挂在 IDE 自带的 MCP 服务器上：IDE 的服务器每个版本接口都在变、要令牌、有「仅路由器」模式，工具调用还要多绕一层，Lua 查找因此很慢。插件自己的服务不依赖 IDE 的 MCP Server 插件，也不需要在 IDE 里开任何开关。

## 开启

1. 插件启动后服务就在跑（打开第一个项目时起）。**设置 → 工具 → EmmyLua 调试** 显示服务状态和本项目的安装状态，可以改端口（默认 9330，被占用时顺延到下一个空端口，并在状态里写明）。
2. **工具 → EmmyLua 调试 → 安装 MCP 到项目…**（或项目打开、第一次启动 Lua 调试会话时右下角的提示）：选安装位置、勾客户端，写进项目里的配置文件，可以提交给全组用。

### 安装写了什么

- **地址**：`http://127.0.0.1:<端口>/mcp`，条目名 `emmylua`。
- **项目**：Claude Code、Cursor、VS Code、Gemini 的配置在 `headers` 里写 `X-EmmyLua-Project` = 本项目目录，服务按它选项目（`lua_code` 查哪个项目）；Agent 不用传 `projectPath`。全组共用一份配置，别人的检出路径不同时，只要这个目录在本机存在就算装好。
- **安装位置**：从项目目录往上找版本管理根（Git、Mercurial、SVN 最外层、Plastic、Perforce 的 P4CONFIG 或 `p4 info` 的 client root）；没有版本管理时往上找含 `.uproject` 的 UE 项目根；都没有用项目目录。IDE 只打开 UE 项目的 `Content/Script` 时也会装到仓库根或 UE 项目根。
- **文件**：Claude Code `.mcp.json`、Cursor `.cursor/mcp.json`、VS Code / Copilot `.vscode/mcp.json`、Gemini CLI `.gemini/settings.json`；Codex 是用户级 `~/.codex/config.toml`（全局配置，默认不勾）。只改我们这一项，其他内容原样保留；文件有注释或尾逗号时只改我们那几项、注释和排版不动，解析不了时给出手动粘贴的片段。
- **旧条目**：以前装的 IDE 自带 MCP 服务器那一项（条目名 `jetbrains` 或产品名如 `idea`、`rider`，地址是本机的 `/sse` 或 `/stream`）和更早的 `emmylua-debug` 会一并删掉，免得 Agent 里出现两份工具、或者还去连 IDE 的服务器。只指向别的地方的同名条目不动。

### 开了几个 IDE

每个 IDE 进程一个服务。第二个 IDE 的端口被占时顺延到下一个，并且把自己打开的项目登记到 `~/.emmylua/mcp-instances/`。Agent 连到 9330 的那个 IDE、但要的项目开在另一个 IDE 里时，请求会被转到那个 IDE；先开的 IDE 关掉后，后开的会自己挪回 9330。所以项目配置里一直写 9330 就行。

从旧版本升级：再点一次「安装 MCP 到项目」，配置就换成插件自己的服务。

## 安全

- 服务只听 127.0.0.1，并校验 `Host` / `Origin`（挡住网页里发来的请求）；配置里没有密钥。
- Agent 只读（看会话、栈、变量、输出）不需要确认。
- Agent 第一次控制某个调试会话（下断点、继续、单步）时，右下角会弹出确认：「本次会话总是允许 / 允许一次 / 拒绝」，60 秒不处理按拒绝。
- Agent 每次附加进程、启动运行配置都要确认；重启会话按控制处理。
- Agent 热重载 UE 里的 Lua（`reload`）按控制处理：第一次弹确认，「本次会话总是允许」后不再问。
- 执行任意 Lua 表达式默认开启（2.5.2 起），每个调试会话里 Agent 第一次执行时会弹确认；不想让 Agent 执行 Lua，在 **设置 → 工具 → EmmyLua 调试** 里关掉「允许 Agent 执行任意 Lua 表达式」，之后只能读变量路径（如 `self.items[3].id`）。
- 调试窗口的「Agent」页能看到 Agent 的每一次调用，可以一键「撤销 Agent 控制」「清除 Agent 断点」。

## Agent 能用的工具

三个工具，用 `action` 区分动作（和 UEToVS 的 VS 调试工具同一种形状）：

| 工具 | 动作 |
| --- | --- |
| `lua_debug_session` | `help` 完整用法 · `status` 会话状态 · `configs` 运行配置 · `launch` 按运行配置以 Debug 启动（`config` 名字，`debug=false` 改成 Run）· `targets` 可附加的进程/设备 · `attach` 附加 · `stop` 结束 · `restart` 重启（按配置重跑或重新附加）· `pause` / `continue` / `step` · `wait` 等下一次暂停 · `reload` 把改过的 Lua 热重载到开着的 UE 编辑器 / 游戏（`files` / `modules` / `changed=true`，经 UELink，不需要调试会话） |
| `lua_debug_breakpoints` | `list` · `add`（`file` + `line` 或 `function` 按函数名；条件、命中次数、日志点、capture + auto_continue 的 Probe）· `remove` · `enable` · `clear`（默认只删 Agent 下的） |
| `lua_debug_inspect` | `stack` · `vms` · `locals` · `eval` · `output`（print 和 Lua 错误）· `probes` · `profile`（采样 `duration_ms`，默认 3 秒、最多 60 秒，返回最耗时的 Lua 函数，`sort` = self / total，`limit` 默认 30） |

### 运行配置

IDE 自带 MCP 的 `execute_run_configuration` 只走 **Run** 执行器；插件的服务不用 IDE 的工具，运行配置也从这里来：

| 需要 | 调用 |
| --- | --- |
| 列运行配置 | `lua_debug_session action=configs`（带 `lua`、`running`、`noDebug`） |
| 以 Debug 启动运行配置（任何语言） | `lua_debug_session action=launch config=<名字>`；Lua 配置等会话连上，`wait_ms` 可以顺便等第一次暂停；`debug=false` 改成 Run |
| 停止 / 重启调试 | `stop` / `restart` |

用 `launch` 启动的非 Lua 配置用 IDE 自己的调试器，它的会话不归 `lua_debug_*` 管。`launch` 每次都弹确认。Lua 附加配置被 Run 启动时也按 Debug 启动（运行按钮也行）。

工具的中文名在 `tools/list` 的 `title` 和 `_meta.titles`（`{"zh", "en"}`）里。

`profile` 不需要确认：采样只观察，不暂停游戏、不改变量；采样期间 Lua 大约慢一倍，结束后恢复。结果按 Lua 指令数统计，花在 C / 引擎接口里的时间不计入。让 Agent 采样时，在这几秒里操作到慢的那个场景。

`reload` 要求 UE 项目里装了 UELink（UEKit，2.4.0 以上）和 UnLua；没开 UE 编辑器或游戏时返回 `target_not_found`，UE 那边没有 `lua.reload` 时返回 `not_supported`。

## 查找和检查 Lua 代码：`lua_code`、`lua_analyze`

`lua_code` 不是调试工具，不需要调试会话，也不弹确认（只读）：它经 emmylua_ls（和编辑器里的跳转、查找引用同一个语言服务器）查 Lua 代码，替代 UEToVS 以前的 `search_lua`、`search_lua_files`、`get_lua_outline`，参数和结果的形状尽量和它们一致。

| 动作 | 用法 | 结果 |
| --- | --- | --- |
| `search` | `query` 名字或片段：前缀、子串、CamelHumps（`OBC` → `OnButtonClicked`）；`M:Fire`、`UI.MainPanel.Show` 限定容器（容器名或文件的模块名）。可选 `kinds`（function / method / class / table / field / variable）、`container`、`match=exact`、`include_locals=false`、`scope=all` | `name`、`kind`、`container`、`file`、`line` / `col`（1 起，指向名字）、`sig`（参数表）、`module`、`local`、`lib` |
| `files` | `query` 文件名、片段或 require 路径（`UI.MainPanel`、`UI/MainPanel`、`MainPan`） | `name`、`path`、`module`、`lib` |
| `outline` | `path` 绝对路径、相对项目或 `Content/Script` 的路径、模块名；可选 `kinds` | `file`、`module`，`items` 按源码顺序 |
| `references` | `query` 名字（按名字找到声明再查），或 `file` + `line` + `col`（或 `file` + `line` + `query`）；`include_declaration` 默认 true | `target`，`items` 每处的 `file`、`line`、`col` 和那一行的内容 `text` |
| `lua_analyze` `definition` | `file` + `line`（+ `col`；不给时取这一行第一个名字，或 `query` 指定名字） | `target`，`items` 每个定义的位置和那一行 |
| `lua_analyze` `info` | `query` 名字，或 `file` + `line` + `col` | `target`、`text`（emmylua_ls 悬停里的类型、签名、注释，超过 4000 字截断） |
| `lua_analyze` `problems` | `path` 文件；`severity` = error / warning（默认，含错误）/ all | `errors`、`warnings` 个数，`items` 每条的 `line`、`col`、`severity`、`code`、`message` 和那一行 `text` |

- `lua_code` 只管找（search / files / outline / references），表里 `lua_analyze` 开头的三行是另一个工具 `lua_analyze`：Agent 经 Agent 面板时 `lua_code` 由面板的 find 代调，`lua_analyze` 照常直接给 Agent。
- `problems` 替代 IDE 自带 MCP 的 `get_file_problems`：Agent 改完 Lua 文件用它检查语法错、未定义的名字、类型不对；`definition` / `info` 替代 `get_symbol_info`。
- 结果是分页信封 `{count, offset, total, hasMore, nextOffset?, items}`，`limit` 最大 200，用 `offset=nextOffset` 往下翻。
- `search` 默认只查项目里的脚本；`scope=all` 再加上库目录（UE 声明、设置里的额外库、emmylua 自带的标准库）里的类型和全局。库目录不逐个文件扫（UE 声明动辄上万个文件）。
- 第一次 `search` 要向 emmylua_ls 取所有项目脚本的符号（几千个文件约 1–2 秒），之后按文件版本缓存，改过的文件才重新取；emmylua_ls 不收的文件（被 `.emmyrc.json` 排除）记住后跳过，过期后在后台重查，不再让调用干等。一次调用超过 2 秒时结果带 `slow`（各步耗时），方便查是哪一步慢。
- 声明来自 emmylua_ls 的 documentSymbol，再加上它不列出的 `---@class` / `---@enum` / `---@field` 注解。`M.x = 1` 这种在表构造之外赋值的字段 emmylua_ls 不列出，找这类用 grep。
- emmylua_ls 还在启动或建索引时工具自己等（最多一分钟）再返回，还没好才返回 `indexing`；没有项目、找不到 emmylua_ls 时返回 `engine_unavailable`，说明里写了怎么办。emmylua_ls 还没启动过（没打开过 Lua 文件）时，第一次调用会顺手启动它。
- 打开了多个项目时默认查焦点项目，结果带 `project`；可以用 `project` 参数指定。

开发者看规范：仓库根目录 [AGENTS.md](../AGENTS.md)「MCP 工具规范」。
