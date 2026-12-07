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
| `examples/load_workspace.rs` | 量冷启动：`cargo run --release -p emmylua_code_analysis --example load_workspace -- <目录>` |

插件启动 emmylua_ls 时设 `MIMALLOC_PURGE_DELAY=0`（`EmmyLuaServerConnection`，用户自己设了就不动）：建索引的临时内存马上还给系统，常驻少约 0.45 GB。

内存（同一 9000 文件工作区，建完索引后的常驻）：上游主干 8.4 GB → 6.5 GB；0.25.1 是 3.6 GB，主干的新引擎（facts、flow 等按文件缓存）本身就大，要再降得改数据结构。

## 跟进上游

上游发新版时，看它修了什么：单个修复按提交挑过来；要整体合并时，把上游新版本原样导入一个临时分支，再把上表的改动逐条重放。
