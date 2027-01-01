//! Read the package manager selected for a play. A role gets that observation
//! from its caller, even if a previous task installed another package tool.

use crate::play::{FactSource, Play, Reason};
use crate::roles::Give;
use crate::source::Step;
use crate::typed::{Ty, Typed, level};

const PROBE: &str = "generated/package-manager.sh";

impl Play<'_> {
    pub(crate) fn package_manager(&mut self, line: usize) -> Result<Typed, Reason> {
        let source = self.st.gathering;
        let ident = if let Some(name) = &self.st.manager {
            name.clone()
        } else {
            let name = self.free_ident("packageManager");
            match source {
                FactSource::Observe => {
                    let script = include_bytes!("package_manager.sh");
                    if !self.project.claim(&self.out.join(PROBE), script, None) {
                        return Err(format!("two different files have the name {PROBE}"));
                    }
                    self.st.embedded.push((PROBE.into(), script.to_vec()));
                    self.facts();
                    self.note(line, "pkg_mgr reads the package manager on the Linux target at the start of the play, also during preview. It needs a supported OS family and stops if selecting APT would require an RPM query".into());
                }
                FactSource::FromCaller => self.observed_parameter(
                    "pkg_mgr", &name, "The package manager observed at the start of the play.", Give::Manager,
                ),
                FactSource::Unavailable => return Err(
                    "pkg_mgr needs gather_facts at the start of the play. A cached or later observation is not converted".into(),
                ),
            }
            self.st.manager = Some(name.clone());
            name
        };
        let code = if source == FactSource::Observe {
            format!("{ident}.text")
        } else {
            ident
        };
        Ok(Typed::word(code, Ty::Str, level::ATOM))
    }

    pub(crate) fn manager_probe(&self) -> Option<(Step, String)> {
        let name = self.st.manager.as_ref()?;
        if self.st.gathering != FactSource::Observe {
            return None;
        }
        let system = self.st.facts.as_ref()?;
        let args = format!(r#"["/bin/sh", "-s", "--", {system}.kernel, {system}.os.family]"#);
        let mut step = Step::new("exec.read", Some(args));
        step.prop("stdin", format!(r#"@embed("./{PROBE}")"#));
        Some((step, name.clone()))
    }
}
