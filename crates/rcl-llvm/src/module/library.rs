//! The module of a scenario in a shared library (spec/library.md, and
//! docs/abi.md of rnclang/runtime, section "Functions of the module").

use rcl_plan::{Plan, ResourceStore};

use super::{Gen, INTERFACE, finish, scenario, takes_inventory};
use crate::Error;
use crate::ir::Body;
use crate::pack::Pack;

/// The version of the interface of a library, `RUNCIL_LIBRARY_VERSION`.
const VERSION: u32 = 0;

/// A `runcil_text` of the header.
const TEXT: &str = "{ptr, i64}";

/// Writes the module of `plan` for a shared library that exports the function
/// `symbol`, which gives a host the table `runcil_library`.
///
/// # Errors
///
/// Those of [`generate_with_resources`](crate::generate_with_resources).
pub fn generate_library(
    plan: &Plan,
    pack: &Pack,
    store: &ResourceStore,
    symbol: &str,
) -> Result<String, Error> {
    let g = scenario(plan, pack, store)?;
    let hosts = g.host_reader(takes_inventory(plan))?;
    let entry = g.library(symbol, &hosts)?;
    Ok(finish(g, &entry))
}

impl Gen<'_> {
    /// A library or a program of cases names the inventory reader only if
    /// an entry can bind a file of hosts.
    pub(super) fn host_reader(&self, needed: bool) -> Result<String, Error> {
        if !needed {
            return Ok("null".to_owned());
        }
        let name = "rcl_library_hosts";
        match self.pack.function(name) {
            Some(f) if f.result == "void" && f.params == ["ptr"] => Ok(format!("@{name}")),
            Some(_) => Err(Error(format!(
                "the pack {} has an unsupported signature for {name}",
                self.pack.name
            ))),
            None => Err(self.unknown("the function rcl_library_hosts")),
        }
    }

    /// The address of a function of the runtime.
    fn exported(&self, name: &str) -> Result<String, Error> {
        match self.pack.function(name) {
            Some(_) => Ok(format!("@{name}")),
            None => Err(self.unknown(&format!("the function {name}"))),
        }
    }

    /// The function `symbol` with the table that it returns.
    fn library(&self, symbol: &str, hosts: &str) -> Result<String, Error> {
        let mut entry = Body::new();
        self.call(&mut entry, &format!("rcl_abi_{INTERFACE}"), &[])?;
        let mut create = Body::new();
        let run = self
            .call(
                &mut create,
                "rcl_library_create",
                &["@program", hosts, "%request"],
            )?
            .ok_or_else(|| self.unknown("rcl_library_create with a result"))?;
        let table = [
            "@library.describe".to_owned(),
            "@library.create".to_owned(),
            self.exported("rcl_library_perform")?,
            self.exported("rcl_library_cancel")?,
            "@library.result".to_owned(),
            self.exported("rcl_library_destroy")?,
        ];
        let addresses: Vec<String> = table.iter().map(|name| format!("ptr {name}")).collect();
        let parts = [
            "@library.description = internal global ptr null\n".to_owned(),
            format!(
                "@library.table = private constant {{i32{}}} {{i32 {VERSION}, {}}}\n\n",
                ", ptr".repeat(table.len()),
                addresses.join(", ")
            ),
            entry.finish_plain(&format!("ptr @{symbol}()"), "ptr @library.table"),
            "\n".to_owned(),
            self.text(
                "@library.describe()",
                "rcl_library_describe",
                &["@program", hosts, "@library.description", "%text"],
            )?,
            "\n".to_owned(),
            create.finish_plain(
                "internal ptr @library.create(ptr %request)",
                &format!("ptr {run}"),
            ),
            "\n".to_owned(),
            self.text(
                "@library.result(ptr %run)",
                "rcl_library_result",
                &["%run", "%text"],
            )?,
        ];
        Ok(parts.concat())
    }

    /// The function `head`, which returns the text that the function `name` of
    /// the runtime writes to `%text`.
    fn text(&self, head: &str, name: &str, args: &[&str]) -> Result<String, Error> {
        let mut body = Body::new();
        body.line(&format!("%text = alloca {TEXT}, align 8"));
        self.call(&mut body, name, args)?;
        body.line(&format!("%value = load {TEXT}, ptr %text, align 8"));
        let head = format!("internal {TEXT} {head}");
        Ok(body.finish_plain(&head, &format!("{TEXT} %value")))
    }
}
