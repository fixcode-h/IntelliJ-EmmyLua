use emmylua_code_analysis::{FileId, SemanticId};
use rowan::TextRange;
use serde::{Deserialize, Serialize};

/// A declaration or member as the `data` of an item that the client sends back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SemanticIdData {
    Decl { file_id: u32, range: (u32, u32) },
    Member { file_id: u32, range: (u32, u32) },
}

impl SemanticIdData {
    pub fn new(id: &SemanticId) -> Option<Self> {
        let encode = |range: TextRange| (range.start().into(), range.end().into());
        match id {
            SemanticId::Decl(key) => Some(SemanticIdData::Decl {
                file_id: key.file_id.id,
                range: encode(key.name_range),
            }),
            SemanticId::Member(key) => Some(SemanticIdData::Member {
                file_id: key.file_id.id,
                range: encode(key.key_range),
            }),
            _ => None,
        }
    }

    pub fn semantic_id(&self) -> SemanticId {
        let decode = |range: &(u32, u32)| TextRange::new(range.0.into(), range.1.into());
        match self {
            SemanticIdData::Decl { file_id, range } => {
                SemanticId::decl(FileId::new(*file_id), decode(range))
            }
            SemanticIdData::Member { file_id, range } => {
                SemanticId::member(FileId::new(*file_id), decode(range))
            }
        }
    }
}
