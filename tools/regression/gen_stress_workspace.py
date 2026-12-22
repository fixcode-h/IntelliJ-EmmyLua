#!/usr/bin/env python3
"""生成极端写法的 Lua 文件：每个文件把一种结构重复到几千次，或让一批函数互相调用。

这些写法都曾经让 emmylua_ls 平方级甚至指数级变慢（一个文件几十秒到跑不完），正常项目的语料里规模不够大、
看不出来。现在每个文件都在一两秒内，谁再变回去，回归把关的整遍诊断用时会立刻翻几倍。

用法：gen_stress_workspace.py <目录>
"""
import pathlib
import random
import sys


def mutual_methods(n, seed):
    """方法之间随机互相调用（有环），没有返回注解：返回类型要顺着调用图推。"""
    r = random.Random(seed)
    out = ["---@class G", "local G = {}"]
    for i in range(n):
        a, b, c = (r.randrange(n) for _ in range(3))
        out += [f"function G:f{i}(x)", f"  local v = self:f{a}(x)", f"  if v then return self:f{b}(v) end",
                f"  return self:f{c}(x)", "end"]
    return out + ["return G"]


def layered_functions(n, seed):
    """只调用前面的函数（无环）：不共享结果时路径数是指数级。"""
    r = random.Random(seed)
    out = ["local G = {}"]
    for i in range(n):
        a, b, c = (r.randrange(max(i, 1)) for _ in range(3))
        out += [f"function G.f{i}(x)", f"  local v = G.f{a}(x)", f"  if v then return G.f{b}(v) end",
                f"  return G.f{c}(x)", "end"]
    return out + ["return G"]


def self_fields(n, seed):
    """self 的字段互相赋值（有环）。"""
    r = random.Random(seed)
    out = ["---@class H", "local H = {}"]
    for i in range(n):
        a, b = (r.randrange(n) for _ in range(2))
        out += [f"function H:m{i}()", f"  self.v{i} = self.v{a}", f"  if self.v{b} then self.v{i} = self.v{b}.x end",
                f"  return self.v{i}", "end"]
    return out + ["return H"]


def long_class(n):
    """一个文件几千个方法：每个方法一个 self，读写自己的字段。"""
    out = ["local M = {}"]
    for i in range(n):
        out += [f"function M:f{i}(a, b)", f"  local x = self.v{i}", "  local y = a.p.q + b.r",
                f"  self.w{i} = x.z + y", f"  return self.w{i}.k", "end"]
    return out + ["return M"]


def config_table(n):
    """导表工具生成的大表，再整个遍历一遍。"""
    out = ["local Cfg = {"]
    out += [f"  [{i}] = {{ id = {i}, name = 'n{i}', cost = {{ 1, 2, {i} }}, desc = 'x' }}," for i in range(n)]
    out += ["}", "for id, row in pairs(Cfg) do", "  print(id, row.id, row.name, row.cost[1])", "end", "return Cfg"]
    return out


def elseif_chain(n):
    out = ["local function f(x)", "  local r", "  if x == 0 then r = 0"]
    out += [f"  elseif x == {i} then r = {i}" for i in range(1, n)]
    return out + ["  end", "  return r", "end", "return f"]


def or_chain(n):
    out = ["local function f(x)", "  if x == 0"]
    out += [f"    or x == {i}" for i in range(1, n)]
    return out + ["  then return x end", "end", "return f"]


def member_guards(n):
    """同一个可空字段反复判空再调用。"""
    out = ["---@class C", "---@field v C|nil", "local C = {}", "function C:go()"]
    out += ["  if self.v then self.v:go() end"] * n
    return out + ["end", "return C"]


def global_constants(n):
    """协议号、枚举那种全是全局常量的文件，后面的引用前面的。"""
    out = ["C0 = 0"]
    out += [f"C{i} = C{i - 1} + 1" for i in range(1, n)]
    return out


def reassigned_local(n):
    out = ["local a = 0"]
    out += [f"a = a + {i}" for i in range(1, n)]
    return out + ["return a"]


def reassigned_field(n):
    """同一个字段在几千个方法里反复赋值、清空、再读：读一次要看它所有的赋值。"""
    out = ["---@class R", "local R = {}", "function R:init() self.t = nil; self.v = nil end",
           "local function NewTimer(id) return { id = id, Stop = function() end } end"]
    for i in range(n):
        out += [f"function R:m{i}()", "  if self.t then self.t:Stop() end", f"  self.t = NewTimer({i})",
                f"  self.v = {{ k{i} = {i} }}", "  self.t = nil", f"  return self.v.k{i}", "end"]
    return out + ["return R"]


def method_chain(n):
    out = ["local B = {}", "function B:s(a) return self end", "local b = B"]
    out += [f"  :s({i})" for i in range(n)]
    return out + ["return b"]


FILES = {
    "mutual_methods.lua": lambda: mutual_methods(60, 1),
    "layered_functions.lua": lambda: layered_functions(120, 1),
    "self_fields.lua": lambda: self_fields(120, 1),
    "long_class.lua": lambda: long_class(3000),
    "config_table.lua": lambda: config_table(4000),
    "elseif_chain.lua": lambda: elseif_chain(1000),
    "or_chain.lua": lambda: or_chain(1000),
    "member_guards.lua": lambda: member_guards(2000),
    "global_constants.lua": lambda: global_constants(5000),
    "reassigned_local.lua": lambda: reassigned_local(2000),
    "reassigned_field.lua": lambda: reassigned_field(600),
    "method_chain.lua": lambda: method_chain(1000),
}


def main():
    root = pathlib.Path(sys.argv[1])
    root.mkdir(parents=True, exist_ok=True)
    for name, lines in FILES.items():
        (root / name).write_text("\n".join(lines()) + "\n", encoding="utf-8")
    # 规则全开、没有外部依赖；语法版本写死，免得默认值变了诊断跟着变
    (root / ".emmyrc.json").write_text('{\n  "runtime": { "version": "Lua5.4" }\n}\n', encoding="utf-8")


if __name__ == "__main__":
    main()
