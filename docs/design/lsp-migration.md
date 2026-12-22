# 语言支持迁移到 LSP

日期：2026-11-16　状态：已实施

## 1. 为什么换

现在的语言支持是 2017 年上游 EmmyLua 的 PSI 实现（`com.tang.intellij.lua` 下的 Grammar-Kit 解析器、stub 索引、Java 写的类型推断）：

- 解析、索引、类型推断全在 IDE 进程里跑，大项目（UE + UnLua 生成的几万行声明）索引慢、占 IDE 堆、打字时推断卡。
- 类型系统停在旧版 EmmyLua 注解：泛型、`---@enum`、`---@overload`、条件类型这些新语法不认。
- 和 VS Code、Neovim 上的 EmmyLua 用的是两套实现，行为对不上，修一个 bug 要改两边。

EmmyLua 官方已经把分析器重写成 Rust 的语言服务器 **emmylua_ls**（`EmmyLuaLs/emmylua-analyzer-rust`，MIT）。VS Code 版 EmmyLua 已经只用它。我们改为 IDE 只做编辑器外壳，语义分析全部交给 emmylua_ls。

## 2. 总体结构

```
IDE 进程                                         emmylua_ls 进程（Rust）
┌──────────────────────────────────┐   stdio    ┌──────────────────────────┐
│ 语法层（本插件，无解析器）         │  LSP JSON  │ 解析 / 索引 / 类型推断     │
│  · 手写词法器：高亮、括号、注释     │ ─────────▶ │ 诊断 / 补全 / 跳转 / 引用  │
│  · 文件类型 Lua、扁平 PSI          │            │ 重命名 / 格式化 / 语义高亮 │
│ LSP 客户端：LSP4IJ                 │ ◀───────── │ 读 .emmyrc.json / .luarc  │
│ 工作区：UE 项目探测、库目录         │            └──────────────────────────┘
│ 调试链路（不依赖语义分析）          │
└──────────────────────────────────┘
```

### 2.1 LSP 客户端：选 LSP4IJ，不用平台自带 LSP API

| | LSP4IJ（Red Hat，EPL-2.0） | IntelliJ 平台 LSP API |
| --- | --- | --- |
| IDEA Community 2025.1 / 2025.2 | 支持 | **不支持**（2025.2 起只在 Ultimate 里，免费模式也只限 Ultimate 安装包） |
| 结构视图、面包屑、调用层次、类型层次 | 有 | 2025.2 没有 |
| 语义高亮、折叠、签名帮助、内联提示、Code Lens | 有 | 部分 |
| 服务器日志 / 报文查看（LSP 控制台） | 有 | 无 |
| 代价 | 用户要多装一个插件（安装本插件时 IDE 会提示一起装） | 无 |

我们基于 IC 2025.2 编译、出一个包（2026-11-16 起去掉了 2025.1，不设上限），平台 API 用不了；LSP4IJ 功能也更全。等 2025.3 合并版普及后再评估是否换平台 API（接口层收在 `lsp/` 包里，换起来只动这一层）。

版本：LSP4IJ 0.30.1（2026-12-22 从 0.21.0 升上来，和用户实际装的、真 IDE 测试用的一致），emmylua_ls 自己维护（基于上游主干 da8bf4c，比 0.25.1 新，见第 6 节和 `FORK.md`；下文写「0.25.1」的行为都是当时量的）。两个版本号都写在 `gradle.properties`，升级只改这里。

### 2.2 语法层：留词法、丢解析器

IDE 里只保留不需要语义的东西，全部基于一个**手写的 Kotlin 词法器**（不再用 JFlex 生成代码）：

- 文件类型 `Lua`（`.lua`、`.lua.txt`），语法高亮（关键字、字符串、数字、注释、`---@` 注解标签），配色页。
- 括号匹配、`--` 注释切换、引号配对、回车缩进和补 `end`、Surround With、后缀模板（都只看 token，见 §2.3）。
- 扁平 PSI：`ParserDefinition` 只把 token 平铺在文件节点下，不建语法树。平台的注释、括号、代码片段编辑器、断点都靠它工作，开销等于一次词法扫描。

语义上的东西（变量是局部还是全局、类名、函数调用）由 emmylua_ls 的**语义高亮**叠加上色。

**配色和旧版一致**：配色键的外部名、默认回退色、配色页条目和 `colorSchemes/Default.xml`、`Darcula.xml` 都照旧版。词法高亮把关键字分成普通 / 控制流 / 逻辑 / goto，运算符分成比较 / 算术 / 位运算 / 连接 / 长度，`--region` 标记和说明分开（`LuaHighlightingLexer`，只在高亮时细分）。语义 token 按 emmylua_ls 实际发的类型和修饰符映射到旧键（`EmmyLuaSemanticTokensColors`：`readonly` 只表示没被重新赋值，`static` 表示全局；关键字、运算符、`self` 留给词法）。emmylua_ls 区分不出的几类（上值、局部函数和全局函数、闭包变量、标准库表 `string`/`math` 本身）按最接近的键上色，旧键保留在配色页里。

### 2.3 功能对照

| 功能 | 旧实现 | 新实现 |
| --- | --- | --- |
| 跳转到定义 / 声明 / 类型定义 / 实现 | PSI reference + stub 索引 | LSP `definition` / `declaration` / `typeDefinition` / `implementation` |
| 补全（含注解补全） | 3 个 CompletionContributor | LSP `completion` + `completionItem/resolve` |
| 查找引用、高亮使用处 | FindUsagesHandler | LSP `references`、`documentHighlight` |
| 重命名 | RenamePsiElementProcessor | LSP `prepareRename` / `rename` |
| 悬停文档 | DocumentationProvider | LSP `hover` |
| 诊断（未定义变量、类型不匹配……） | 17 个 Inspection | LSP 诊断（pull + publish），规则在 `.emmyrc.json` 的 `diagnostics` 里开关 |
| 快速修复 | 部分 Inspection 自带 | LSP `codeAction` |
| 格式化 | 自写 FormattingModel + 「代码样式 → Lua」设置页 | LSP `formatting` / `rangeFormatting`。emmylua_ls 0.25.1 内置的是 Rust 写的 `emmylua_formatter`（不是 EmmyLuaCodeStyle），规则从被格式化的文件往上找 `.luafmt.toml` / `luafmt.toml`，**不读 `.editorconfig` 和 `.emmyrc.json`**；缩进宽度、Tab / 空格、文末换行由 IDE 随请求发送（IDE 侧来自「代码样式 → 常规」或 `.editorconfig`），会盖掉文件里的 `indent`；有语法错误的文件原样返回。插件不下发格式化配置，只在设置页给「打开 / 新建 .luafmt.toml」（模板接近旧版默认，`project/LuaFormatterConfig`）和 schema 补全（`schemas/luafmt.schema.json`，照 `emmylua_formatter/src/config/mod.rs` 手写，升级 emmylua_ls 时核对）。旧版的「函数前后 / require 块后补空行」「循环条件对齐」没有对应。emmylua_formatter 只对齐源码里已经对齐过的表（某个字段 `=` 前有两个以上空格，`formatter/expr.rs` 的 `field_requests_alignment`），旧版用户按 Ctrl+Alt+L 看着像没反应，所以整个文件的格式化由插件接管（`format/LuaFormattingService`）：给表字段 `=` 前补两个空格作提示，交给插件自带的同版本 `luafmt` 命令行，项目里没有 `.luafmt.toml` 时用模板当默认配置；选中一段、设置里关掉「主动对齐表字段」、找不到 luafmt 时仍走 LSP |
| 语义高亮、彩虹变量 | Annotator + RainbowVisitor | LSP `semanticTokens`（彩虹变量不再提供） |
| 代码折叠 | FoldingBuilder | LSP `foldingRange`（去掉 require 行的 imports 折叠区，`editor/LuaFoldingBuilder`）。插件自己限时（3 秒）去取，超时用上次的结果；LSP4IJ 的折叠功能对 Lua 关掉，因为它的 `LSPCodeBlockExtendWordSelectionHandler` 在选词（双击、Ctrl+W、Ctrl+点击）的模态框里不限时等 foldingRange，服务器一忙就卡在「正在选择给定偏移的单词」 |
| 扩选（Ctrl+W） | SelectWordHandler | LSP `selectionRange`，同理由插件限时 500ms 去取（`lsp/LuaSelectionRange`），LSP4IJ 自带的关掉 |
| 结构视图 | StructureViewFactory | IDE 侧词法大纲 `structure/LuaOutline`（只列顶层的类/模块表、函数、方法、表字段，函数显示为「名字(参数)」，参数和函数体里的东西不作为子项）。不用 `documentSymbol`：emmylua_ls 会把函数里的局部变量、`if` 块、`...` 都列出来，LSP4IJ 也只在打开时取一次，服务器没准备好就一直空着 |
| 面包屑、粘性行 | StructureViewFactory | LSP `documentSymbol` |
| 转到符号 / 类（Ctrl+Alt+Shift+N） | goto contributors | LSP `workspace/symbol` |
| 参数提示（Ctrl+P） | ParameterInfoHandler | LSP `signatureHelp` |
| 参数名 / 类型内联提示 | ParameterHintsProvider | LSP `inlayHint` |
| 调用层次 | CallHierarchyProvider | LSP `callHierarchy` |
| 类型层次 | — | LSP `typeHierarchy`（emmylua_ls 里我们自己加的） |
| 继承关系行标记（覆盖 / 被覆盖） | LineMarkerProvider | LSP `codeLens`（emmylua_ls 给出「n 个引用 / 实现」） |
| 文档链接（`require("a.b")` 可点击） | reference | LSP `documentLink` + `definition` |
| 标准库声明 | 插件带的 `std/` | emmylua_ls 内置（按 `runtime.version`，带中文翻译） |
| 库目录、源码根 | Lua SDK、模块类型、Lua 源码根 | `.emmyrc.json` 的 `workspace.library` / `workspaceRoots`，加上插件自动探测（§3） |
| Lua 版本 | 设置里的语言级别 | `.emmyrc.json` 的 `runtime.version`；插件设置里选的版本作为默认值下发 |
| 新建 Lua 文件、实时模板 | 有 | 保留（只靠文件类型判断上下文，不用 PSI） |
| 回车补 `end` / `until` / `}`、块内缩进、打 `end` 回退缩进、`---` 回车续行 | EnterHandler + FormattingModel | **基于词法器提供**（`editor/LuaBlocks`、`LuaEnterHandler`、`LuaLineIndentProvider`、`LuaTypedHandler`）。emmylua_ls 0.25.1 声明了 `onTypeFormatting` 但处理函数返回空，所以缩进在 IDE 侧做 |
| 后缀模板、Surround With | 有 | **基于词法器提供**：后缀模板只认名字 / 成员链 / 下标 / 调用 / 括号表达式，认不准不提供；Surround 按选中的整行包。emmylua_ls 另有 `@` 触发的后缀补全（`completion.postfix`） |
| 生成函数注解（`---@param` / `---@return`） | 意图动作 | **基于词法器提供**（意图动作「生成函数注解」）：emmylua_ls 0.25.1 的 `codeAction` 没有这一项 |
| 「外部库」节点、拼写检查词典 | 库提供者、`lua.dic` | **提供**：`AdditionalLibraryRootsProvider` 只展示 emmylua_ls 用的库目录（UE 声明、额外库）；`lua.dic` 补回 |
| `.emmyrc.json` 补全和校验 | 无 | JSON Schema（拷自 emmylua-analyzer-rust，版本随 `emmyLuaLsVersion`），JSON 插件为可选依赖 |
| 内联变量、移动文件改 require | 有 | **去掉**。LSP 没有对应能力；移动文件时 emmylua_ls 通过 `willRenameFiles` 能改 require 的就会改 |
| Lua SDK、Lua 模块类型、LuaCheck 外部工具 | 有 | **去掉**（诊断由 emmylua_ls 做） |

### 2.4 配置

emmylua_ls 自己读工作区根目录的 `.emmyrc.json`（也认 `.luarc.json`、`.emmyrc.lua`），改了自动重载。插件**不另造配置格式**：

- 插件通过 `workspace/configuration`（section `emmylua`）下发一份「部分配置」，emmylua_ls 把它合并在 `.emmyrc.json` 之后：对象逐项合并、数组取并集。所以用户写的库目录和插件探测到的库目录会叠加，不会互相覆盖。
- 同一份部分配置还写进 `<IDE system>/emmylua/emmyrc/<项目>.json`，用环境变量 `EMMYLUALS_CONFIG` 交给 emmylua_ls：它只等配置请求 5 秒，IDE 刚启动忙时会超时，库目录整个丢掉（UE 声明全都找不到）。这个文件在 `.emmyrc.json` 之前合并，标量以用户文件为准。
- 插件下发的内容：自动探测到的 UE 库目录（§3）、设置页里填的额外库目录、默认 Lua 版本（只在 `.emmyrc.json` 没写时生效）、默认关掉的诊断（`diagnostics.disable`）。
- 默认关掉的诊断现在只有 `unnecessary-if`：emmylua_ls 0.25.1 把字段第一次赋的字面量当成字段类型（`self.bFlag = false` 推成 `false`，`self.Timer = nil` 推成 `nil`），后面再赋别的值也不放宽，`if self.bFlag then` 就报「永远为假」；面向对象的 Lua 里字段几乎都这样初始化，误报太多（2026-11-18 用户报）。`disable` 优先于 `enables`、数组又和用户配置取并集，所以用户在配置文件的 `diagnostics.enables` 里写了 `unnecessary-if` 时插件不下发，想要这条诊断就这样打开。升级 emmylua_ls 时用 `emmylua_check` 跑一下「字段先赋 false、别处赋 true、再 if」的例子，上游修好了就去掉（`EmmyLuaWorkspaceConfig.DEFAULT_DISABLED_DIAGNOSTICS`）；2026-12-22：我们这份里 `false`、`nil` 初始化的都不再报（按字段的其他写入推类型），但返回字面量的桩函数（子类运行时覆盖）还会报几百条，所以仍默认关。
- 设置页（设置 → 语言和框架 → EmmyLua）只放：emmylua_ls 路径（留空用插件自带的）、额外库目录、是否自动探测 UE 项目、默认 Lua 版本，和「打开 / 新建 .emmyrc.json」「打开 / 新建 .luafmt.toml」按钮。

### 2.5 服务器进程

- 每个 IDE 项目一个 emmylua_ls 进程，stdio 通信；关项目或设置变化时由 LSP4IJ 停掉 / 重启。
- 可执行文件随插件打包在 `<插件目录>/server/<平台>/emmylua_ls[.exe]`，平台为 `win32-x64`、`win32-arm64`、`darwin-x64`、`darwin-arm64`、`linux-x64`、`linux-arm64`。解压后丢了可执行位时插件补上。
- 设置里填了路径就用填的（自己编的版本或包管理器装的）；都找不到时在编辑器顶部提示，并给「打开设置」按钮。

## 3. UE / UnLua 工作区

IDE 常常只打开 UE 项目里的 `Content/Script`。UnLua 编辑器里「Generate IntelliSense」生成的蓝图和 UE 类型声明在项目外面（一般是 `<UE项目>/Plugins/UnLua/Intermediate/IntelliSense`），所以以前蓝图类型、`UE.xxx` 都解析不到。

插件启动服务器前做一次探测（复用 `UnrealIntelliSenseRoots`，纯 `java.nio`，已有单测）：

1. 从项目目录往上找含 `*.uproject` 的目录，最多 8 层。找不到就什么也不加。
2. 在 UE 项目下找这些目录，存在的都加进 `workspace.library`：
   - `Intermediate/IntelliSense`
   - `Plugins/<插件>/Intermediate/IntelliSense`，插件目录下没有时再看 `Plugins/<分类>/<插件>/Intermediate/IntelliSense`（UnLua 生成的就在 `Plugins/UnLua/Intermediate/IntelliSense`）
   - UnLua 插件（`.uplugin` 名字以 UnLua 开头）自带的静态声明 `Content/IntelliSense`
   - UnLua 插件自带的 Lua 脚本 `Content/Script`（`UnLua.Class` 等的实现），有没有 UELink 声明都加
3. 加进库的目录只做索引和跳转，不报诊断；`Content/Script` 本身仍是工作区根，`require("A.B")` 按它解析。
4. 设置里可以关掉自动探测。探测结果在「EmmyLua」设置页上显示，方便确认。

IntelliSense 目录重新生成时，emmylua_ls 的文件监听会增量更新索引，不用重启。

### 3.1 UELink 后台增量生成（2026-11-16）

UnLua 的 Generate IntelliSense 要手动点、整遍生成。UEKit 的 UELink 2.5 起可以在 UE 编辑器后台生成同格式的声明（**默认关闭**，协议见 UEKit 的 `docs/protocol.md`「Lua 声明」）：

- 输出 `<UE项目>/Intermediate/UELink/LuaDecl/`（`Native/`、`Blueprint/`、`UE.lua`、拷来的 `UnLua/` 静态声明），清单 `.uelink-luadecl.json` 记每个文件的内容哈希；蓝图编译、资源保存 / 改名 / 删除、Live Coding 后只写内容变了的文件。
- `UnrealIntelliSenseRoots.find`：这个目录有清单时**只用它**，不再加 UnLua 生成的目录（同名类型重复定义会让跳转出现两个目标）；没有时照旧。
- 文件增删改由 emmylua_ls 自己监听库目录（库目录在工作区外时它用 notify 监听），不用重启；只有库目录本身变了（第一次生成完、删掉目录退回 UnLua）才要重启，`UnrealDeclWatcher` 每 15 秒看一眼几个路径，变了就重启。
- 开关在 IDE 设置里（项目设置 `unrealLuaDecl`，默认关）：勾上 / 取消时按名片 `Saved/UELink/instances/*.json` 找开着的编辑器调 `/rpc` 的 `luadecl.enable`（`UELinkClient`）；UE 那边也记在本机个人配置里。勾着时 `UnrealDeclWatcher` 发现新开的编辑器（PID 变了）还没开就补开；没勾时不动 UE 那边（可能是在 UE 控制台开的）。
- 蓝图单独一个开关（项目设置 `unrealLuaDeclBlueprints`「蓝图也生成声明」，默认关，用户 2026-11-17 定）：关着时只生成 C++ 反射类型（`Native/`、`UE.lua`），不扫蓝图、用户定义结构体 / 枚举，也不响应蓝图编译 / 保存 / 改名 / 删除；整遍比对时删掉之前生成的 `Blueprint/`。经 `luadecl.enable` 的 `blueprints` 下发（UELink 2.7+，UE 那边也记在个人配置 `[UELink.LuaDecl] Blueprints`；老版本忽略这个参数、照旧生成蓝图）。`luadecl.status` 回报的 `blueprints` 和 IDE 不一致时，`UnrealDeclWatcher` 和主动刷新按 IDE 的改过来。总开关关着时只记下蓝图开关，不碰 UE。
- 主动刷新：工具菜单「UE 反射声明（EmmyLua）」和设置页按钮，`luadecl.run`：刷新（只写变了的）、补全全部蓝图（`loadBlueprints`，蓝图开关关着时置灰）、全部重写（`force`）。

## 4. 调试链路

新调试链路（附加、Android 真机、MCP）本来就不靠类型推断，只有四处碰了旧 PSI，改法：

| 位置 | 旧依赖 | 改为 |
| --- | --- | --- |
| 行内变量值（`LuaInlineValuePainter`） | 遍历 PSI 找本行的局部变量、参数、赋值目标 | 用词法器扫当前行的名字 token，排除关键字和 `.`/`:` 后面的成员名，再按调试器给的变量表取值。效果相同，不用等索引 |
| 求值输入框（`LuaDebuggerEditorsProvider`） | `LuaExprCodeFragmentImpl` | 用 Lua 文件类型的普通代码片段（扁平 PSI），保留高亮和括号匹配 |
| 调用栈里的文件链接（`LuaTracebackFilter`） | `LuaFileUtil` 按源码根找文件 | 调试链路已有的 `IdeaSourceFileIndex`（按文件名索引 + 路径后缀匹配） |
| 断点类型、图标 | `LuaFileType`、`LuaIcons` | 搬到新包，不变 |

## 5. 删除和改名

- 删除：`psi/`、`stubs/`、`ty/`、`reference/`、`search/`、`codeInsight/`、`editor/`（除保留的编辑器小功能）、`comment/`、`refactoring/`、`hierarchy/`、`usages/`、`folding/`、`documentation/`、`annotator/`、`ext/`、`project/` 里的 SDK / 模块类型 / 源码根、`gen/` 整个目录、`*.flex`、`*.bnf`、`src/main/resources/std`、`src/main/compat`、对应的 inspection / intention 说明资源。
- 包名：剩下的代码（调试、MCP、Android、各 `modules/`）全部从 `com.tang.intellij.lua` 改为 `com.fixcode.intellij.lua`，目录一起改。
- **不改的持久化字符串**（改了用户设置会丢）：运行配置类型 ID、`@State` 的名字和存储文件（`EmmyLuaDebugSettings`、`emmylua-debug.xml` 等）、断点类型 ID、插件 ID `com.fixcode.emmylua.enhanced`、语言 ID `Lua`、文件类型名 `lua`。
- 版权头：上游文件删掉后自然没有了；新写的文件不加文件头。仍保留上游代码的文件保留原 Apache 头（许可证要求），仓库根 `LICENSE.txt` 不动。

## 6. 出包

- emmylua_ls 的源码在仓库里（`native/emmylua-analyzer-rust`，基于上游主干 da8bf4c（0.25.1 之后、未发版），2026-12-07 起自己维护，改动见它的 `FORK.md`）。`auto-release.yml` 调 `emmylua-ls.yml` 现编各平台的 emmylua_ls 和 luafmt，放到 `build/emmylua-ls/<平台>/`，Gradle 的 `prepareSandbox` 把它拷进插件的 `server/` 目录；`verify.yml` 只编 linux-x64 跑冒烟测试。编不出来直接让出包失败，不出没有服务器的包。
- 本地开发：运行 `.github/scripts/build-emmylua-ls.sh` 编本机平台的（需要 Rust 工具链）；不编也能编插件，运行时用设置里的路径或 PATH 里的 `emmylua_ls`。
- 自动版本号、按提交生成更新日志、回写 `version.properties` 的流程不变。

## 7. 性能目标

| 指标 | 目标 | 说明 |
| --- | --- | --- |
| 打字时高亮延迟 | 无可感知延迟 | 只有词法器在 IDE 里跑，单 token 增量重扫 |
| IDE 堆占用 | 不再随 Lua 代码量增长 | 索引都在 emmylua_ls 进程里，IDE 不建 stub 索引 |
| 冷启动到第一次跳转可用 | 5 万行声明（UnLua IntelliSense 量级）< 10 秒 | emmylua_ls 并行索引；之后的跳转、补全 < 100 毫秒 |
| 项目打开时 IDE 索引 | 不再出现 Lua 的「正在建索引」 | 去掉了 stub / 文件索引 |

实测（2026-11-17，emmylua_ls 0.25.1，云端 Linux x64）：5 万行生成声明冷启动到第一次跳转 0.3 秒，20 万行 0.9 秒。CI 的 `Verify Plugin` 每次用 `.github/scripts/lsp-smoke.py` 跑一遍（UE 布局下的跳转 + 冷启动计时，超过 30 秒失败），结果在运行摘要里。

## 8. 风险

- 用户要多装 LSP4IJ：本插件声明为必需依赖，IDE 安装本插件时会提示一起装；从磁盘装 zip 时也会提示下载缺的依赖。README 写清楚。
- emmylua_ls 和旧实现的诊断规则不完全一样，第一次用可能多出或少了一些提示。规则可在 `.emmyrc.json` 里关。
- 彩虹变量、后缀模板这些去掉的功能，有人用再按需补（可以基于词法器做）。
