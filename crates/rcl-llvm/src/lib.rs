//! Writes LLVM IR for a plan and runs the kit. [`generate`] writes the
//! module of a plan for a target, and [`build`] goes from the module to a
//! program. The caller keeps the module in between: its digest is part of
//! the key of the build cache.
//!
//! The generator writes the module for slice 1
//! (design/architecture.md, sections 4.2 and 5, of rnclang/rnclang). The
//! module starts with the triple and the data layout of the pack and with
//! its `abi.ll`. It holds constants for text and positions, one function
//! for each expression, a table for each step and each sequence, the
//! command-line table, and `main`, which calls `rcl_run`.
//! [`generate_tests`] writes a separate program with the selected template
//! tests and their dependencies. Its entry point calls `rcl_run_tests`.
//! [`generate_library`] writes the module of a shared library, which has a
//! function with the table of spec/library.md in the place of `main`.
//! [`generate_cases`] writes the program that holds the conformance cases
//! of a file. Its entry point calls `rcl_run_case`. When the pack lets
//! the caller choose the inventory reader, the program includes it if
//! at least one entry has a parameter of type `Inventory`.
//! It keeps the positions of map keys for diagnostics, joins the parts of
//! a command that spreads lists, and uses the result layout of the pack
//! for field reads, including fields reached through a step's output.
//!
//! The generator learns every runtime function, table and operation from
//! `abi.json` of the pack. It builds a table by the names of its fields and
//! calls a function with the types that `abi.json` gives. A name that the
//! pack does not know is an error of the build, and so is an operation, an
//! argument or a result field of the plan that the pack does not know.
//!
//! [`build`] goes on from the module to a program: it runs `llvm-as` and
//! `lld` of a kit with the link arguments of the pack.

mod build;
mod ir;
mod module;
mod pack;

pub use build::{
    BITCODE, IR, Library, LinkMode, PROGRAM, Stop, Tools, build, build_library, library_args,
    link_args,
};
pub use module::{
    Case, TestFile, generate, generate_cases, generate_library, generate_tests,
    generate_with_resources,
};
pub use pack::{Abi, Function, Link, Operation, Pack, Table, TableField};

/// The commit of the specification that `spec.lock` of runcil pins.
pub const SPEC_COMMIT: &str = env!("RCL_SPEC_COMMIT");

/// An error of the build.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error(pub String);

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}
