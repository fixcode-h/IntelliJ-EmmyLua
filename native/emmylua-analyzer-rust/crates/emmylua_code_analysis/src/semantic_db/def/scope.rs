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

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ScopeChild {
    Scope(u32),
    /// Position in `FileFacts.decls` (IntelliJ-EmmyLua: was the decl's
    /// `SemanticId`, 32 bytes a child instead of 8).
    Decl(u32),
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Scope {
    pub id: u32,
    pub parent: Option<u32>,
    pub kind: ScopeKind,
    pub start: TextSize,
    pub end: TextSize,
    pub children: Vec<ScopeChild>,
}
