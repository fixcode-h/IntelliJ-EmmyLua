#!/usr/bin/env python3
"""生成一个 UE + UnLua 风格的 Lua 工作区，给回归对比和性能基准用。

输出是确定的：同样的参数每次生成一模一样的文件（固定随机种子），所以诊断结果能和基线逐条比。

布局照用户的真实项目：
  <out>/Script/            工作区（UI、玩法、公共模块、配置表），UnLua.Class 写法、跨文件 require
  <out>/LuaDecl/           库目录：UE 反射声明（---@class 继承链、字段、方法），像 UELink / UnLua 生成的
  <out>/Script/.emmyrc.json  把 LuaDecl 设成库

刻意放进去的写法：
  - 有意的错误（拼错的全局、未定义字段、参数个数不对、未使用的局部），让诊断不是空的；
  - 长 if/elseif 链、长 and/or 链、长方法链（性能上的已知 N² 点），按比例放进少数文件；
  - `T|nil` 字段判空后再调方法、回调里显式 self（以前出过问题的写法）。

用法：gen_ue_workspace.py <输出目录> [--files 9000] [--decls 3000] [--seed 1]
"""
import argparse
import json
import os
import random
import shutil
import zlib

BASE_CLASSES = ["UObject", "AActor", "APawn", "ACharacter", "UActorComponent", "UUserWidget", "UGameInstanceSubsystem"]
WIDGETS = ["UButton", "UTextBlock", "UImage", "UCanvasPanel", "UListView", "UProgressBar"]
VERBS = ["Get", "Set", "Update", "Refresh", "Find", "Apply", "Reset", "Load", "Notify", "Play"]
NOUNS = ["Health", "Item", "Skill", "Quest", "Buff", "Target", "Score", "Level", "Slot", "Reward", "State", "Timer"]


def name(rng, prefix=""):
    return prefix + rng.choice(VERBS) + rng.choice(NOUNS)


def write(path, text):
    os.makedirs(os.path.dirname(path), exist_ok=True)
    # UE 项目在 Windows 上常见 CRLF；一部分文件用 CRLF，覆盖读文件时的换行处理。
    newline = "\r\n" if zlib.crc32(os.path.basename(path).encode()) % 7 == 0 else "\n"
    with open(path, "w", encoding="utf-8", newline=newline) as f:
        f.write(text)


def gen_decls(out, count, rng):
    """UE 反射声明：基础类 + count 个派生类，每个类若干字段和方法。"""
    lines = ["---@meta", ""]
    lines.append("---@class UObject")
    lines.append("---@field Name string")
    lines.append("local UObject = {}")
    lines.append("---@return string")
    lines.append("function UObject:GetName() end")
    lines.append("---@return boolean")
    lines.append("function UObject:IsValid() end")
    for base in BASE_CLASSES[1:]:
        lines.append(f"---@class {base} : UObject")
        lines.append(f"local {base} = {{}}")
        lines.append(f"---@param DeltaSeconds number")
        lines.append(f"function {base}:ReceiveTick(DeltaSeconds) end")
        lines.append(f"function {base}:ReceiveBeginPlay() end")
    for w in WIDGETS:
        lines.append(f"---@class {w} : UUserWidget")
        lines.append(f"---@field OnClicked FMulticastDelegate")
        lines.append(f"local {w} = {{}}")
        lines.append(f"---@param Text string")
        lines.append(f"function {w}:SetText(Text) end")
    lines.append("---@class FMulticastDelegate")
    lines.append("local FMulticastDelegate = {}")
    lines.append("---@param Owner any")
    lines.append("---@param Func function")
    lines.append("function FMulticastDelegate:Add(Owner, Func) end")
    lines.append("")
    lines.append("---@class UE")
    lines.append("UE = {}")
    lines.append("---@class UnLua")
    lines.append("UnLua = {}")
    lines.append("---@return table")
    lines.append("function UnLua.Class(...) end")
    write(os.path.join(out, "LuaDecl", "UE.lua"), "\n".join(lines) + "\n")

    classes = []
    for i in range(count):
        cls = f"U{rng.choice(NOUNS)}Data_{i}"
        base = rng.choice(BASE_CLASSES + [c for c in classes[-20:]])
        body = [f"---@class {cls} : {base}"]
        for j in range(rng.randint(3, 12)):
            body.append(f"---@field {rng.choice(NOUNS)}{j} {rng.choice(['number', 'string', 'boolean', 'integer'])}")
        body.append(f"local {cls} = {{}}")
        for j in range(rng.randint(4, 20)):
            m = name(rng) + str(j)
            body.append("---@param A number")
            body.append("---@param B string|nil")
            body.append(f"---@return {rng.choice(['number', 'string', 'boolean', cls])}")
            body.append(f"function {cls}:{m}(A, B) end")
        body.append(f"UE.{cls} = {cls}")
        sub = f"{i % 40:02d}"
        write(os.path.join(out, "LuaDecl", "Native", sub, f"{cls}.lua"), "---@meta\n\n" + "\n".join(body) + "\n")
        classes.append(cls)
    return classes


def long_elseif(rng, n):
    out = ["    local r = 0"]
    for k in range(n):
        kw = "if" if k == 0 else "elseif"
        out.append(f"    {kw} v == {k} then r = r + {rng.randint(1, 9)}")
    out.append("    end")
    out.append("    return r")
    return out


def long_andor(n):
    return ["    return " + " or ".join(f"(v == {k} and {k * 2})" for k in range(n))]


def long_chain(n):
    return ["    local b = self.Builder", "    return b" + "".join(f":Add({k})" for k in range(n)) + ":Build()"]


def gen_script(out, idx, rng, classes, modules, heavy):
    """一个 UnLua 脚本：类、require、方法、回调，少量有意的错误。"""
    kind = rng.choice(["UI", "Gameplay", "Gameplay", "UI", "Common"])
    cls = f"{kind}_{rng.choice(NOUNS)}_{idx}"
    base = rng.choice(classes) if kind != "UI" else "UUserWidget"
    reqs = rng.sample(modules, k=min(len(modules), rng.randint(0, 4)))
    lines = [f"---@class {cls} : {base}", f"---@field Button_1 UButton", f"---@field Title UTextBlock",
             f"---@field Cached {rng.choice(classes)}|nil", "local M = UnLua.Class()", ""]
    for r in reqs:
        lines.append(f'local {r.split(".")[-1]} = require("{r}")')
    lines.append("")
    lines.append("function M:Construct()")
    lines.append("    self.Count = 0")
    lines.append("    self.Busy = false")
    lines.append("    self.Button_1.OnClicked:Add(self, self.OnClick)")
    lines.append("end")
    lines.append("")
    lines.append("function M:OnClick()")
    lines.append("    self.Count = self.Count + 1")
    lines.append("    if self.Busy then return end")
    lines.append("    self.Busy = true")
    lines.append("    self.Title:SetText(tostring(self.Count))")
    lines.append("    if self.Cached == nil then return end")
    lines.append(f"    local n = self.Cached:GetName()")
    lines.append("    return n")
    lines.append("end")
    for j in range(rng.randint(2, 10)):
        m = name(rng) + str(j)
        lines.append("")
        lines.append("---@param v integer")
        lines.append("---@return integer")
        lines.append(f"function M:{m}(v)")
        r = rng.random()
        if r < 0.15 and reqs:
            mod = reqs[0].split(".")[-1]
            lines.append(f"    local x = {mod}.Calc(v, {rng.randint(1, 5)})")
            lines.append("    return x")
        elif r < 0.25:
            # 回调里显式 self（v2.6.24 崩溃那种写法）
            lines.append("    self:Load(function(self) return self.Count end)")
            lines.append("    return v")
        elif r < 0.32:
            lines.append(f"    local unused_{j} = v * 2")
            lines.append("    return v")
        elif r < 0.36:
            # 有意的错误：拼错的全局、未定义字段、参数个数
            lines.append(f"    pritn(v)")
            lines.append(f"    return self.NotDeclared{j} or v")
        else:
            lines.append(f"    for i = 1, v do self.Count = self.Count + i end")
            lines.append("    return self.Count")
        lines.append("end")
    if heavy:
        lines.append("")
        lines.append("---@param v integer")
        lines.append("function M:Dispatch(v)")
        lines.extend(long_elseif(rng, heavy))
        lines.append("end")
        lines.append("---@param v integer")
        lines.append("function M:Pick(v)")
        lines.extend(long_andor(heavy // 4))
        lines.append("end")
        lines.append("function M:Chain()")
        lines.extend(long_chain(heavy // 4))
        lines.append("end")
    lines.append("")
    lines.append("return M")
    sub = f"{kind}/{idx % 60:02d}"
    write(os.path.join(out, "Script", sub, f"{cls}.lua"), "\n".join(lines) + "\n")


def gen_module(out, path, rng):
    lines = ["local M = {}", "",
             "---@param a integer", "---@param b integer", "---@return integer",
             "function M.Calc(a, b)", "    return a * b + 1", "end", "",
             "M.Table = {"]
    for k in range(rng.randint(5, 60)):
        lines.append(f"    Key{k} = {rng.randint(0, 999)},")
    lines.append("}")
    lines.append("")
    lines.append("return M")
    write(os.path.join(out, "Script", *path.split(".")) + ".lua", "\n".join(lines) + "\n")


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("out")
    ap.add_argument("--files", type=int, default=9000)
    ap.add_argument("--decls", type=int, default=3000)
    ap.add_argument("--seed", type=int, default=1)
    ap.add_argument("--heavy", type=int, default=6, help="带长 elseif / and-or / 方法链的文件数")
    ap.add_argument("--chain", type=int, default=400, help="长链的分支数")
    args = ap.parse_args()

    rng = random.Random(args.seed)
    if os.path.exists(args.out):
        shutil.rmtree(args.out)
    classes = gen_decls(args.out, args.decls, rng)
    modules = [f"Common.Util_{i}" for i in range(max(1, args.files // 50))]
    modules += [f"Config.Cfg_{i}" for i in range(max(1, args.files // 100))]
    for m in modules:
        gen_module(args.out, m, rng)
    heavy_at = set(rng.sample(range(args.files), k=min(args.heavy, args.files)))
    for i in range(args.files):
        gen_script(args.out, i, rng, classes, modules, args.chain if i in heavy_at else 0)
    rc = {
        "runtime": {"version": "Lua5.4"},
        "workspace": {"library": ["${workspaceFolder}/../LuaDecl"]},
    }
    with open(os.path.join(args.out, "Script", ".emmyrc.json"), "w", encoding="utf-8") as f:
        json.dump(rc, f, indent=2)
    print(f"generated {args.files} scripts + {len(modules)} modules + {args.decls} decls in {args.out}")


if __name__ == "__main__":
    main()
