//! IntelliJ-EmmyLua: the member index drops a file by the exports it was
//! added with; after edits and removals it must hold what a full build holds.
use crate::semantic_db::SemanticDatabase;
use crate::semantic_db::index::members::build_workspace_member_index;
use crate::semantic_db::tests::portable_test_root;
use crate::{Emmyrc, FileId, WorkspaceId};
use std::sync::Arc;

fn set(db: &mut SemanticDatabase, id: u32, path: &str, source: &str) {
    db.set_file(
        FileId::new(id),
        Some(portable_test_root().join(path)),
        source.into(),
    );
}

fn assert_matches_full_build(db: &SemanticDatabase) {
    let incremental = db
        .workspace_index
        .members
        .get(&WorkspaceId::Main)
        .expect("main member index")
        .contents();
    let full = build_workspace_member_index(db, WorkspaceId::Main).contents();
    assert!(!full.is_empty());
    assert_eq!(incremental, full);
}

#[test]
fn edited_and_removed_files_leave_the_member_index_as_a_full_build() {
    let mut db = SemanticDatabase::new();
    db.update_config(Arc::new(Emmyrc::default()));
    db.add_main_workspace(portable_test_root());
    set(
        &mut db,
        1,
        "shared.lua",
        "---@class Shared\n---@field a number\nlocal M = {}\nM.x = 1\nM.t = { y = 2 }\nM.t.z = 3\nfunction M:f() self.w = 1 end\nreturn M\n",
    );
    set(
        &mut db,
        2,
        "user.lua",
        "local S = require('shared')\nS.extra = 1\nS.t.deep = 2\nGlobalT = {}\nGlobalT.k = 1\n---@class Shared\n---@field b string\n",
    );
    set(
        &mut db,
        3,
        "other.lua",
        "GlobalT.j = 2\nlocal t = {}\nt.q = 1\nreturn t\n",
    );
    assert_matches_full_build(&db);

    set(
        &mut db,
        2,
        "user.lua",
        "local S = require('shared')\nS.extra2 = 1\nGlobalT = {}\nGlobalT.k2 = 1\n",
    );
    assert_matches_full_build(&db);
    set(
        &mut db,
        1,
        "shared.lua",
        "local M = {}\nM.only = 1\nreturn M\n",
    );
    assert_matches_full_build(&db);
    set(&mut db, 3, "moved/other.lua", "GlobalT.j = 3\n");
    assert_matches_full_build(&db);
    db.remove_file(FileId::new(2));
    assert_matches_full_build(&db);
}
