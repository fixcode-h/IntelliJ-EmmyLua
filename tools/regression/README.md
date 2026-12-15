# emmylua_ls 回归把关

用户的约束是「效果不能差」：emmylua_ls 的改动（省内存、提速、修误报）不能让诊断意外变化，也不能让别处变慢变胖。这里把以前每次手工做的对比固定成脚本，CI（`.github/workflows/emmylua-regression.yml`）在改到 `native/emmylua-analyzer-rust` 或本目录时跑。

## 查什么

- **诊断逐条对比**：`corpora.json` 里的语料（kong、koreader、apisix 按固定提交浅取，外加 `gen_ue_workspace.py` 生成的 UE + UnLua 风格项目）各跑两遍 `emmylua_check`：建完索引直接查，和 `EMMYLUA_CHECK_RELEASE_CACHES=1`（先释放语法树、流程图、使用点，检查时由文本重建，语言服务器走的路径）。两遍必须一样，并且和 `baseline/diagnostics/<语料>.txt` 逐条一样。
- **性能对基线**：`regression_bench`（`crates/emmylua_code_analysis/examples/regression_bench.rs`）量加载、空闲内存、编辑一次的延迟、整遍诊断用时和内存，对 `baseline/bench.json` 卡门槛。每项跑两遍取最好的；时间允许慢 35–50%，内存允许多 10–15%，并且要同时超过一个绝对差才算变差。

## 本地跑

```bash
cd native/emmylua-analyzer-rust
cargo build --release -p emmylua_check
cargo build --release -p emmylua_code_analysis --example regression_bench
cd ../..
python3 tools/regression/run.py \
  --check native/emmylua-analyzer-rust/target/release/emmylua_check \
  --bench native/emmylua-analyzer-rust/target/release/examples/regression_bench
```

语料和生成的项目缓存在 `build/regression/`，输出（每个语料的 JSON、这次的性能数字 `out/bench.json`）在 `build/regression/out/`。`--only diag|bench` 只跑一半，`--corpus kong` 只跑某个语料。

## 有意改变时

修了误报、换了数据结构，诊断或性能本来就该变：加 `--update` 重写基线，把 `baseline/` 的变化和代码一起提交，PR 里基线的 diff 就是这次改动的影响，审的时候逐条看。

- 诊断基线在哪台机器上生成都一样。
- 性能基线要在 CI 上生成（本机和 GitHub 的机器速度不同）：手动运行 `emmylua_ls regression` 工作流并勾上「update」，从产物 `regression-output` 里拿 `baseline/bench.json`；或者直接拷产物里的 `out/bench.json`。
