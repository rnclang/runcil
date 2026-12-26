//! The lexer, the parser, the tree, the comments and the positions of Runcil
//! source. One parser serves the compiler, the formatter and the linter.

mod annotation;
pub mod ast;
mod documentation;
pub mod lexer;
pub mod parser;
pub mod token;

pub use lexer::{Lexed, lex};
pub use parser::{Parsed, TemplateFile, parse, parse_template};
pub use token::{Comment, Kind, StrLit, StrPart, Token};
