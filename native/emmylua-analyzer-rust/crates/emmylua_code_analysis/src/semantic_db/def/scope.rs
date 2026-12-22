use rowan::TextSize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ScopeKind {
    Chunk,
    Block,
    LocalStat,
    AssignStat,
    ForStat,
    ForRangeStat,
    FuncStat,
    Closure,
    Repeat,
}

/// A lexical scope. The scopes of a file are listed in source order, a scope
/// before the ones inside it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Scope {
    pub parent: Option<u32>,
    pub kind: ScopeKind,
    pub start: TextSize,
    pub end: TextSize,
}
