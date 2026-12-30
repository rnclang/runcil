//! Linux fields beyond the portable FileInfo of fs.stat.

use crate::play::{Play, Reason};
use crate::source::{Item, Step, string};
use crate::typed::{Ty, Typed, level};

impl Play<'_> {
    /// Keep a normal fs.stat for missing paths, skipped tasks and ordinary
    /// reads. One extra read supplies all four Linux fields from one inode.
    pub(crate) fn linux_stat(
        &mut self,
        step: &Step,
        name: &str,
        line: usize,
    ) -> Result<Vec<Item>, Reason> {
        if !["issock", "uid", "gid"]
            .iter()
            .any(|key| self.uses.contains_key(&format!("{name}.stat.{key}")))
        {
            return Ok(vec![]);
        }
        let Some(alias) = &step.alias else {
            return Ok(vec![]);
        };
        if step.props.iter().any(|p| p.key == "policy") {
            return Err("a stat with Linux metadata and a task policy is not converted".into());
        }
        let id = self.free_ident("metadata");
        let mut read = Step::new(
            "exec.read",
            Some(format!(
                r#"["stat", "-c", "%f:%u:%g:%04a", "--", {alias}.output.path]"#
            )),
        );
        read.alias = Some(id.clone());
        read.session.clone_from(&step.session);
        read.prop("when", format!("{alias}.output has value"));
        let mut invalid = Step::new(
            "fail",
            Some(string(
                "Expected Linux file type, owner, group and mode from stat",
            )),
        );
        let pattern = "'^[0-9a-f]{4}:[0-9]+:[0-9]+:[0-7]{4}$'";
        invalid.prop(
            "when",
            format!(r#"not {id}.skipped and not regex.matches({id}.text ?? "", {pattern})"#),
        );
        if step.get("sensitive").is_some() {
            read.prop("sensitive", "true");
            invalid.prop("sensitive", "true");
        }
        self.st.stat_details.insert(alias.clone(), id);
        self.note(
            line,
            "stat.issock, stat.uid and stat.gid need GNU stat on the target host".into(),
        );
        Ok(vec![Item::Step(read), Item::Step(invalid)])
    }

    pub(crate) fn linux_field(
        &self,
        alias: &str,
        key: &str,
        exists: &Typed,
        known: bool,
    ) -> Result<Option<Typed>, Reason> {
        let Some(id) = self.st.stat_details.get(alias) else {
            return Ok(None);
        };
        let field = |i| format!(r#"split({id}.text ?? "", ":")[{i}]"#);
        let value = match key {
            "issock" => {
                let yes = format!(r#"startsWith({id}.text ?? "", "c")"#);
                let test = Typed::test(yes.clone(), level::ATOM, format!("not {yes}"), level::NOT);
                if known {
                    test
                } else {
                    crate::expr::both(exists.clone(), test)
                }
            }
            "uid" | "gid" if known => {
                let text = field(if key == "uid" { 1 } else { 2 });
                Typed::new(format!("parse[int]({text})"), Ty::Int, level::ATOM)
            }
            "mode" if known => Typed::new(field(3), Ty::Str, level::ATOM),
            "uid" | "gid" => {
                return Err(format!(
                    "stat.{key} needs a test of stat.exists in the same condition"
                ));
            }
            _ => return Ok(None),
        };
        Ok(Some(value))
    }
}
