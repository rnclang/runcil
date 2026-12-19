//! The lexer, the parser, the tree, the comments and the positions of Runcil
//! source. One parser serves the compiler, the formatter and the linter.

pub mod lexer;
pub mod token;

pub use lexer::{Lexed, lex};
pub use token::{Comment, Kind, StrLit, StrPart, Token};
