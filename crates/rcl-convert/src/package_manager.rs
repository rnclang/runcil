//! Read the package manager selected for a play. A role gets that observation
//! from its caller, even if a previous task installed another package tool.

use crate::play::{Play, Reason};
use crate::roles::{Give, Take};
use crate::source::{Param, Step};
use crate::typed::{Given, Ty, Typed, level};

const PROBE: &str = "generated/package-manager.sh";

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) enum Source {
    #[default]
    Observe,
    FromCaller,
    Unavailable,
}

impl Play<'_> {
    pub(crate) fn package_manager(&mut self, line: usize) -> Result<Typed, Reason> {
        let source = self.st.manager_source;
        let ident = if let Some(name) = &self.st.manager {
            name.clone()
        } else {
            let name = self.free_ident("packageManager");
            match source {
                Source::Observe => {
                    let script = include_bytes!("package_manager.sh");
                    if !self.project.claim(&self.out.join(PROBE), script, None) {
                        return Err(format!("two different files have the name {PROBE}"));
                    }
                    self.st.embedded.push((PROBE.into(), script.to_vec()));
                    self.facts();
                    self.note(line, "pkg_mgr reads the package manager on the Linux target at the start of the play, also during preview. It needs a supported OS family and stops if selecting APT would require an RPM query".into());
                }
                Source::FromCaller => self.manager_parameter(&name),
                Source::Unavailable => return Err(
                    "pkg_mgr needs gather_facts at the start of the play. A cached or later observation is not converted".into(),
                ),
            }
            self.st.manager = Some(name.clone());
            name
        };
        let code = if source == Source::Observe {
            format!("{ident}.text")
        } else {
            ident
        };
        Ok(Typed::word(code, Ty::Str, level::ATOM))
    }

    fn manager_parameter(&mut self, name: &str) {
        let doc = vec!["The package manager observed at the start of the play.".into()];
        self.st.file.params.push(Param {
            doc: doc.clone(),
            name: name.into(),
            ty: "string".into(),
            default: None,
            secret: false,
        });
        self.st.takes.push(Take {
            name: "ansible_facts.pkg_mgr".into(),
            ident: name.into(),
            ty: Ty::Str,
            default_yaml_type: None,
            checked_type: None,
            default: None,
            nullable: false,
            constant: false,
            computed: false,
            assumed: false,
            inherited: false,
            origin: None,
            private: false,
            given: Given::word(),
            give: Give::Manager,
            doc,
        });
    }

    pub(crate) fn manager_probe(&self) -> Option<(Step, String)> {
        let name = self.st.manager.as_ref()?;
        if self.st.manager_source != Source::Observe {
            return None;
        }
        let system = self.st.facts.as_ref()?;
        let args = format!(r#"["/bin/sh", "-s", "--", {system}.kernel, {system}.os.family]"#);
        let mut step = Step::new("exec.read", Some(args));
        step.prop("stdin", format!(r#"@embed("./{PROBE}")"#));
        Some((step, name.clone()))
    }
}
