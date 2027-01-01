//! The keyword `throttle`: at most so many hosts work on a task at the same
//! time. It becomes `sharedLimit`, which counts in the whole run.

use crate::args::Arg;
use crate::play::{Inherit, Play, Reason, include_of, kept};
use crate::source::{self, Group, Item, Prop};
use crate::value::Scalar;
use crate::yaml::{Kind, Node};

/// The property of the step or of the group.
const LIMIT: &str = "sharedLimit";

/// The number of hosts, or nothing for a value without an effect.
fn hosts(value: &Node) -> Result<Option<i64>, Reason> {
    let arg = Arg::of(value);
    let n = match arg.scalar() {
        Some(Scalar::Int(n)) => Some(*n),
        Some(Scalar::Str(text)) => text.trim().parse().ok(),
        _ => None,
    };
    let n = n.ok_or("throttle that is not a literal number is not converted")?;
    Ok((n > 0).then_some(n))
}

/// The task without the keyword.
fn without(node: &Node) -> Node {
    let mut node = node.clone();
    if let Kind::Map(entries) = &mut node.kind {
        entries.retain(|(key, _)| key.text() != Some("throttle"));
    }
    node
}

impl Play<'_> {
    /// Converts a task or a block with the limit that it has, or that a block
    /// around it has.
    pub(crate) fn task(
        &mut self,
        node: &Node,
        end: usize,
        inh: &Inherit,
    ) -> Result<Vec<Item>, Reason> {
        let own = node.get("throttle");
        if own.is_none() && inh.throttle.is_none() {
            return self.plain_task(node, end, inh);
        }
        let limit = match own {
            Some(value) => hosts(value)?,
            None => inh.throttle,
        };
        let stripped = own.map(|_| without(node));
        let plain = stripped.as_ref().unwrap_or(node);
        let mut inner = inh.clone();
        inner.throttle = limit;
        if node.get("block").is_some() {
            return self.plain_task(plain, end, &inner);
        }
        inner.throttle = None;
        if let Some(module) = include_of(node) {
            if own.is_some() && module.starts_with("include") {
                return Err(format!("Ansible does not accept throttle on {module}"));
            }
            // The tasks take the limit of the import, or of a block around it.
            if limit.is_some() {
                return Err(format!(
                    "throttle around the tasks of {module} is not converted: write it on the tasks"
                ));
            }
            return self.plain_task(plain, end, &inner);
        }
        let Some(limit) = limit else {
            return self.plain_task(plain, end, &inner);
        };
        let items = self.plain_task(plain, end, &inner)?;
        self.limited(plain, items, limit)
    }

    /// The steps of one task, of which `limit` hosts run at a time. A loop
    /// counts for its host and not for each item, so it stands in a group.
    fn limited(
        &mut self,
        node: &Node,
        mut items: Vec<Item>,
        limit: i64,
    ) -> Result<Vec<Item>, Reason> {
        let acts = |i: &&mut Item| matches!(i, Item::Step(_) | Item::Group(_));
        let once = |props: &[Prop]| !props.iter().any(|p| p.key == "each");
        let prop = Prop::expr(LIMIT, limit.to_string());
        let mut steps = items.iter_mut().filter(acts);
        match (steps.next(), steps.next()) {
            (None, _) => return Ok(items),
            (Some(Item::Step(step)), None) if once(&step.props) => {
                step.props.push(prop);
                return Ok(items);
            }
            (Some(Item::Group(group)), None) if once(&group.props) => {
                group.props.push(prop);
                return Ok(items);
            }
            _ => {}
        }
        if !self.private(node) {
            return Err("throttle on a task with several steps, or with a loop, is converted only if no later task reads its result: the steps stand in a group".into());
        }
        let mut tags = Vec::new();
        for item in &mut items {
            let own = match item {
                Item::Step(step) => std::mem::take(&mut step.tags),
                Item::Group(group) => std::mem::take(&mut group.tags),
                _ => continue,
            };
            if !own.is_empty() {
                tags = own;
            }
        }
        // A later file cannot read a name inside the group either.
        for name in self.names_below(node).0 {
            if let Some(scope) = self.st.scopes.last_mut() {
                scope.remove(&name);
            }
            self.st.hidden.insert(name.clone(), kept(&name, node.line));
        }
        let place = format!("Task at {}:{}", self.input.path, node.line);
        Ok(vec![Item::Group(Group {
            title: source::string(&place),
            props: vec![prop],
            tags,
            steps: items,
            ..Group::default()
        })])
    }
}
