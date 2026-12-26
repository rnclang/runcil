//! The value annotations `@embed` and `@embed.bytes` (language.md, chapter
//! 23): files of the project in the place of a value.

use std::collections::HashMap;

use rcl_diag::Code;
use rcl_plan::{Expr, ExprKind, Level, Type};
use rcl_syntax::ast::EmbeddedFile;

use crate::Checker;

/// The files that the value annotations of a module name. The key is the
/// name of the source file and the offset of the annotation there: a
/// template file has its own annotations. The value is the path of the file
/// in the project. A file that could not be read has no entry.
pub type Embeds = HashMap<(String, u32), String>;

impl Checker<'_> {
    pub(super) fn embedded(&mut self, file: &EmbeddedFile) -> Option<Expr> {
        let key = (self.source.name().to_owned(), file.span.start);
        let Some(path) = self.catalog.embeds.get(&key) else {
            self.error(
                Code::ModuleNotFound,
                file.path.span,
                "the annotation needs a file of the project",
            );
            return None;
        };
        Some(Expr {
            at: self.pos(file.span),
            ty: if file.bytes {
                Type::Bytes
            } else {
                Type::String
            },
            level: Level::Public,
            kind: ExprKind::Resource { path: path.clone() },
        })
    }
}
