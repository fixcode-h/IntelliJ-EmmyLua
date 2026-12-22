#!/usr/bin/env python3
"""emmylua_ls 的回归把关：诊断逐条对比 + 性能对基线。

用户的约束是「效果不能差」：省内存、提速的改动不能让诊断变了、也不能让别处变慢变胖。
这个脚本把以前每次手工做的对比固定下来，CI（.github/workflows/emmylua-regression.yml）每次改到
native/emmylua-analyzer-rust 都跑：

1. 诊断：对 corpora.json 里的语料（三个开源项目按固定提交取，外加 gen_ue_workspace.py 生成的 UE 风格项目、
   gen_stress_workspace.py 生成的极端写法）跑 emmylua_check，两种方式各一遍：
     - 普通（建完索引直接检查）；
     - EMMYLUA_CHECK_RELEASE_CACHES=1（先释放语法树、流程图、使用点，检查时由文本重建，语言服务器的路径）。
   两种结果必须一样，且和 baseline/diagnostics/<语料>.txt 逐条一样。
2. 性能：regression_bench 在 kong、生成的大号 UE 项目、极端写法上量加载、空闲内存、编辑延迟、整遍诊断，对
   baseline/bench.json 卡门槛（时间放宽多些，CI 机器有波动；内存收紧些）。GitHub 的机器快慢能差一倍，
   所以每次同时量一份和 emmylua 无关的固定计算（calibrate_ms），时间按它折算到基线那台机器再比。

有意改变诊断或性能时（修了误报、换了数据结构），加 --update 重写基线，基线的 diff 跟着 PR 一起审。

用法：
  run.py --check <emmylua_check> --bench <regression_bench> [--work <缓存目录>] [--only diag|bench]
         [--corpus <名字> ...] [--update] [--summary <markdown 文件，通常是 $GITHUB_STEP_SUMMARY>]
"""
import argparse
import collections
import difflib
import hashlib
import json
import os
import pathlib
import shutil
import subprocess
import sys
import time

HERE = pathlib.Path(__file__).resolve().parent
BASELINE = HERE / "baseline"
CORPORA = json.loads((HERE / "corpora.json").read_text(encoding="utf-8"))


def log(msg):
    print(msg, flush=True)


def fetch_git(spec, dest):
    """浅取一个固定提交；已经是那个提交就不动。"""
    head = dest / ".git" / "FETCH_HEAD"
    if head.exists() and spec["commit"] in head.read_text():
        return
    dest.mkdir(parents=True, exist_ok=True)
    run = lambda *a: subprocess.run(["git", *a], cwd=dest, check=True, capture_output=True)
    run("init", "-q")
    for attempt in range(4):
        try:
            run("fetch", "-q", "--depth", "1", spec["repo"], spec["commit"])
            break
        except subprocess.CalledProcessError:
            if attempt == 3:
                raise
            time.sleep(2 ** (attempt + 1))
    run("checkout", "-q", "--force", "FETCH_HEAD")


def generate(spec, dest):
    stamp = dest / ".generated"
    script = HERE / spec["script"]
    args = spec.get("args", [])
    key = " ".join(args) + " " + hashlib.sha256(script.read_bytes()).hexdigest()
    if stamp.exists() and stamp.read_text() == key:
        return
    # 自己以前生成的先清掉：换了参数后留下的文件会混进语料。
    if stamp.exists():
        shutil.rmtree(dest)
    subprocess.run([sys.executable, str(script), str(dest), *args], check=True, stdout=subprocess.DEVNULL)
    stamp.write_text(key)


def prepare(name, work):
    spec = CORPORA[name]
    dest = work / name
    if spec["kind"] == "git":
        fetch_git(spec, dest)
    else:
        generate(spec, dest)
    return dest / spec.get("root", "")


def run_check(check, root, release, out_json):
    env = dict(os.environ)
    env.pop("EMMYLUA_CHECK_RELEASE_CACHES", None)
    if release:
        env["EMMYLUA_CHECK_RELEASE_CACHES"] = "1"
    t = time.monotonic()
    p = subprocess.run([check, str(root), "-f", "json", "--output", str(out_json)],
                       env=env, capture_output=True, text=True)
    elapsed = time.monotonic() - t
    # 有诊断时 emmylua_check 返回 1；被信号杀掉（栈溢出、panic 中止）是崩溃。
    if p.returncode < 0 or p.returncode > 1 or not out_json.exists():
        tail = "\n".join(p.stderr.splitlines()[-20:])
        raise RuntimeError(f"emmylua_check crashed on {root} (exit {p.returncode}):\n{tail}")
    return elapsed


def normalize(out_json, root):
    """每条诊断一行：相对路径:行:列 [代码] 消息，排序后可以直接 diff。"""
    data = json.loads(out_json.read_text(encoding="utf-8") or "[]")
    root = str(pathlib.Path(root).resolve())
    lines = []
    for entry in data:
        path = entry["file"]
        rel = os.path.relpath(path, root).replace(os.sep, "/") if path.startswith(root) else path
        for d in entry["diagnostics"]:
            start = d["range"]["start"]
            code = d.get("code", "")
            msg = " ".join(str(d.get("message", "")).split())
            lines.append(f"{rel}:{start['line'] + 1}:{start['character'] + 1} [{code}] {msg}")
    lines.sort()
    return lines


def code_counts(lines):
    c = collections.Counter()
    for line in lines:
        start = line.find(" [")
        end = line.find("] ", start)
        c[line[start + 2:end] if start >= 0 and end > start else "?"] += 1
    return c


def check_diagnostics(args, work, report):
    ok = True
    names = [n for n, s in CORPORA.items() if s.get("diagnostics", True) and (not args.corpus or n in args.corpus)]
    report.append("### 诊断逐条对比\n")
    report.append("| 语料 | 条数 | 和基线 | 释放缓存后 | 用时 |")
    report.append("| --- | --- | --- | --- | --- |")
    details = []
    for name in names:
        root = prepare(name, work)
        out = work / "out"
        out.mkdir(exist_ok=True)
        a, b = out / f"{name}.json", out / f"{name}.release.json"
        for f in (a, b):
            f.unlink(missing_ok=True)
        log(f"[diag] {name}: emmylua_check")
        secs = run_check(args.check, root, False, a)
        log(f"[diag] {name}: emmylua_check (release caches)")
        run_check(args.check, root, True, b)
        lines, lines_released = normalize(a, root), normalize(b, root)
        base_file = BASELINE / "diagnostics" / f"{name}.txt"
        if args.update:
            base_file.parent.mkdir(parents=True, exist_ok=True)
            base_file.write_text("\n".join(lines) + "\n", encoding="utf-8")
        base = base_file.read_text(encoding="utf-8").splitlines() if base_file.exists() else None
        same_base = base == lines
        same_release = lines_released == lines
        ok &= same_base and same_release
        report.append(f"| {name} | {len(lines)} | {'一致' if same_base else ('没有基线' if base is None else '**不一致**')} "
                      f"| {'一致' if same_release else '**不一致**'} | {secs:.1f} 秒 |")
        if base is not None and not same_base:
            details.append(diff_report(name, "基线", base, "这次", lines))
        if not same_release:
            details.append(diff_report(name, "建完直接查", lines, "释放缓存后再查", lines_released))
    report.append("")
    report.extend(details)
    return ok


def diff_report(name, a_name, a, b_name, b, limit=60):
    out = [f"#### {name}：{a_name} → {b_name}\n"]
    ca, cb = code_counts(a), code_counts(b)
    rows = [(k, ca[k], cb[k]) for k in sorted(set(ca) | set(cb)) if ca[k] != cb[k]]
    if rows:
        out.append("| 代码 | " + a_name + " | " + b_name + " |")
        out.append("| --- | --- | --- |")
        out.extend(f"| {k} | {x} | {y} |" for k, x, y in rows)
        out.append("")
    diff = [l for l in difflib.unified_diff(a, b, a_name, b_name, n=0, lineterm="")
            if not l.startswith("@@")]
    shown = diff[:limit]
    out.append("```diff")
    out.extend(shown)
    if len(diff) > limit:
        out.append(f"... 还有 {len(diff) - limit} 行")
    out.append("```\n")
    return "\n".join(out)


# 每项：(允许比基线差的比例, 允许的绝对差)。两个都超过才算变差：小数字的波动不算。
TOLERANCE = {
    "load_ms": (0.35, 500),
    "diagnose_ms": (0.35, 1000),
    "edit_ms": (0.50, 5),
    "idle_mb": (0.10, 30),
    "peak_mb": (0.15, 50),
}
LABELS = {"load_ms": "加载（毫秒）", "idle_mb": "空闲内存（MB）", "edit_ms": "编辑一次（毫秒，中位数）",
          "diagnose_ms": "整遍诊断（毫秒）", "peak_mb": "诊断时内存（MB）"}


def machine_speed(now, base):
    """这台机器比量基线那台慢多少倍（1.5 = 慢一半）；基线或这次没量校准时按一样快算。"""
    mine, theirs = now.get("calibrate_ms"), base.get("calibrate_ms")
    if not mine or not theirs:
        return 1.0
    # 校准只能大致代表分析的负载，差得离谱时宁可少折一点，由人来看。
    return min(max(mine / theirs, 0.5), 2.5)


def run_bench(args, work):
    results = {}
    for name, spec in CORPORA.items():
        bench = spec.get("bench")
        if not bench or (args.corpus and name not in args.corpus):
            continue
        root = prepare(name, work)
        cmd = [args.bench, str(root)]
        if bench.get("edit"):
            cmd += ["--edit", bench["edit"], "--edits", str(bench.get("edits", 20))]
        if bench.get("diagnose"):
            cmd.append("--diagnose")
        best = None
        # 跑两遍取每项最好的一次，压掉 CI 机器的波动。
        for i in range(bench.get("runs", 2)):
            log(f"[bench] {name}: run {i + 1}")
            p = subprocess.run(cmd, capture_output=True, text=True)
            if p.returncode != 0:
                raise RuntimeError(f"regression_bench failed on {name}:\n{p.stderr[-2000:]}")
            r = json.loads(p.stdout.strip().splitlines()[-1])
            r.pop("files", None)
            best = r if best is None else {k: min(v, r.get(k, v)) for k, v in best.items()}
        results[name] = best
    return results


def check_bench(args, work, report):
    results = run_bench(args, work)
    measured = json.dumps(results, indent=2, ensure_ascii=False) + "\n"
    log(f"[bench] measured:\n{measured}")
    # 这次的数字总是留一份（CI 产物里有），在 CI 上建基线时拷过来就行。
    (work / "out").mkdir(exist_ok=True)
    (work / "out" / "bench.json").write_text(measured, encoding="utf-8")
    base_file = BASELINE / "bench.json"
    if args.update:
        base_file.write_text(measured, encoding="utf-8")
    base = json.loads(base_file.read_text(encoding="utf-8")) if base_file.exists() else {}
    ok = True
    report.append("### 性能对基线\n")
    report.append("| 语料 | 指标 | 基线 | 这次 | 折算后 | 变化 | 结论 |")
    report.append("| --- | --- | --- | --- | --- | --- | --- |")
    speeds = []
    for name, r in results.items():
        speed = machine_speed(r, base.get(name, {}))
        speeds.append(f"{name} {speed:.2f}")
        for key, label in LABELS.items():
            if key not in r:
                continue
            now, old = r[key], base.get(name, {}).get(key)
            if old is None:
                report.append(f"| {name} | {label} | — | {now} | | | 没有基线 |")
                continue
            ratio, absolute = TOLERANCE[key]
            fair = now / speed if key.endswith("_ms") else now
            change = (fair - old) / old if old else 0
            worse = fair > old * (1 + ratio) and fair - old > absolute
            ok &= not worse
            verdict = "**变差**" if worse else ("变好" if fair < old * (1 - ratio) else "容差内")
            shown = f"{fair:.2f}" if key == "edit_ms" else f"{fair:.0f}"
            report.append(f"| {name} | {label} | {old} | {now} | {shown} | {change:+.0%} | {verdict} |")
    report.append("")
    report.append(f"这台机器用时是量基线那台的几倍（按固定计算量的）：{'，'.join(speeds)}；「折算后」是除掉它的时间，"
                  "内存不折算。时间允许比基线慢 35–50%（同时超过绝对差才算），内存允许多 10–15%。\n")
    return ok


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--check", help="emmylua_check 可执行文件")
    ap.add_argument("--bench", help="regression_bench 可执行文件")
    ap.add_argument("--work", default=str(HERE.parents[1] / "build" / "regression"))
    ap.add_argument("--only", choices=["diag", "bench"])
    ap.add_argument("--corpus", action="append", help="只跑这几个语料（可重复）")
    ap.add_argument("--update", action="store_true", help="用这次的结果重写基线")
    ap.add_argument("--summary")
    args = ap.parse_args()
    work = pathlib.Path(args.work).resolve()
    work.mkdir(parents=True, exist_ok=True)

    report = ["## emmylua_ls 回归把关\n"]
    ok = True
    try:
        if args.only in (None, "diag"):
            if not args.check:
                ap.error("--check is required")
            ok &= check_diagnostics(args, work, report)
        if args.only in (None, "bench"):
            if not args.bench:
                ap.error("--bench is required")
            ok &= check_bench(args, work, report)
    except RuntimeError as e:
        report.append(f"**出错**：\n\n```\n{e}\n```\n")
        ok = False
    if args.update:
        report.append("已用这次的结果重写基线（--update）。\n")
    report.append("结论：" + ("通过" if ok or args.update else "**没通过**。看上面标粗的行："
                  "是有意的（修了误报等）就用 `--update` 重写基线、把基线的变化一起提交；不是有意的就是回归。"))
    text = "\n".join(report) + "\n"
    print(text)
    if args.summary:
        with open(args.summary, "a", encoding="utf-8") as f:
            f.write(text)
    sys.exit(0 if ok or args.update else 1)


if __name__ == "__main__":
    main()
