//! Write static data only for expressions that reach the generated program.

use std::fmt::Write as _;

use rcl_plan::{Expr, Type};

use super::{Body, Error, Gen};

impl Gen<'_> {
    /// A resource constant belongs to the whole module, even when separate
    /// test projects reach its contents through different names.
    pub(super) fn resource(
        &mut self,
        body: &mut Body,
        expr: &Expr,
        path: &str,
        dest: &str,
    ) -> Result<(), Error> {
        let asset = self
            .plan
            .resource(path)
            .ok_or_else(|| Error(format!("unknown resource {path}")))?;
        let data = self
            .store
            .get(asset)
            .ok_or_else(|| Error(format!("missing or inconsistent contents for {path}")))?;
        let function = match expr.ty {
            Type::String => {
                if std::str::from_utf8(data).is_err() {
                    return Err(Error(format!("text resource {path} is not valid UTF-8")));
                }
                "rcl_v_str"
            }
            Type::Bytes => "rcl_v_bytes",
            _ => return Err(Error(format!("invalid type of resource {path}"))),
        };
        let constant = format!("@resource.{}", asset.sha256);
        if self.embedded.insert(&asset.sha256) {
            let _ = write!(
                self.tables,
                "{constant} = private unnamed_addr constant [{} x i8] c\"",
                data.len()
            );
            crate::ir::escape(data, &mut self.tables);
            self.tables.push_str("\"\n");
        }
        self.call(body, function, &[&constant, &asset.size.to_string(), dest])?;
        Ok(())
    }
}
