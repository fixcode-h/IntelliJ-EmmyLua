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

## 跟进上游

上游发新版时，看它修了什么：单个修复按提交挑过来；要整体合并时，把上游新版本原样导入一个临时分支，再把上表的改动逐条重放。
