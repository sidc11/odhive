//! Dependencies between the modules of the index: the `depends` tree of a
//! module, the modules that use it ("used by"), dependencies the project
//! can't load and dependency cycles.
//!
//! Only the copy Odoo loads counts (the index holds one module per name).
//! A module with an empty `depends` depends on `base`, as Odoo's
//! `load_manifest` makes it; `base` itself depends on nothing.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde::{Deserialize, Serialize};

use super::index::IndexedModule;

/// Most nodes one [`DependencyGraph::tree`] holds; past it the remaining
/// branches are left out and the tree is marked `truncated`.
pub const MAX_TREE_NODES: usize = 5000;

/// Deepest a [`DependencyGraph::tree`] goes (Odoo's own trees are about 20
/// deep); deeper branches are left out and the tree is marked `truncated`.
pub const MAX_TREE_DEPTH: usize = 128;

/// Why a dependency can't be loaded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DependencyProblem {
    /// No folder of the project holds it.
    Missing,
    /// Its manifest can't be read.
    Unreadable,
    /// Its manifest says `installable: False`.
    NotInstallable,
}

/// One node of a `depends` tree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct DependencyNode {
    /// Technical name.
    pub name: String,
    /// Why it can't be loaded, if it can't.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub problem: Option<DependencyProblem>,
    /// It is already one of its own ancestors in this tree: a cycle. Its
    /// dependencies are not repeated.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cycle: bool,
    /// It was already shown higher up or to the left in this tree; its
    /// dependencies are not repeated.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub repeated: bool,
    /// Its own dependencies, in manifest order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schema(no_recursion)]
    pub depends: Vec<DependencyNode>,
}

/// A module's `depends` tree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct DependencyTree {
    /// The module itself, with its dependencies below it.
    pub root: DependencyNode,
    /// More than [`MAX_TREE_NODES`] nodes or deeper than [`MAX_TREE_DEPTH`]:
    /// some branches are left out.
    pub truncated: bool,
}

/// What the module browser shows about one module's dependencies.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct ModuleDependencies {
    /// Direct dependencies, in manifest order (`base` when it lists none).
    pub depends: Vec<String>,
    /// Modules that list it directly, sorted by name.
    pub used_by: Vec<String>,
    /// Every module that needs it, directly or through others, sorted.
    pub used_by_all: Vec<String>,
    /// Dependencies, direct or not, that can't be loaded, sorted by name.
    pub problems: BTreeMap<String, DependencyProblem>,
    /// It is part of a dependency cycle.
    pub in_cycle: bool,
}

/// The dependencies between the modules of one index.
#[derive(Debug, Clone, Default)]
pub struct DependencyGraph {
    /// Module → direct dependencies (Odoo's, with the implicit `base`).
    depends: BTreeMap<String, Vec<String>>,
    /// Module → modules listing it directly.
    used_by: BTreeMap<String, BTreeSet<String>>,
    /// Modules in the index that can't be loaded themselves.
    unusable: HashMap<String, DependencyProblem>,
    /// Modules that are part of a cycle.
    in_cycle: BTreeSet<String>,
    /// The cycles, each sorted, sorted.
    cycles: Vec<Vec<String>>,
}

/// The dependencies Odoo uses for a module whose manifest lists `listed`.
#[must_use]
pub fn effective_depends(name: &str, listed: &[String]) -> Vec<String> {
    if name == "base" {
        Vec::new()
    } else if listed.is_empty() {
        vec!["base".to_owned()]
    } else {
        let mut seen = BTreeSet::new();
        listed
            .iter()
            .filter(|d| seen.insert(d.as_str()))
            .cloned()
            .collect()
    }
}

impl DependencyGraph {
    /// The graph of `modules` (an index scan).
    #[must_use]
    pub fn new(modules: &[IndexedModule]) -> Self {
        let mut graph = Self::default();
        for m in modules {
            let name = &m.technical_name;
            let deps = match &m.manifest {
                Some(info) => {
                    if !info.installable {
                        graph
                            .unusable
                            .insert(name.clone(), DependencyProblem::NotInstallable);
                    }
                    effective_depends(name, &info.depends)
                }
                None => {
                    graph
                        .unusable
                        .insert(name.clone(), DependencyProblem::Unreadable);
                    Vec::new()
                }
            };
            for d in &deps {
                graph
                    .used_by
                    .entry(d.clone())
                    .or_default()
                    .insert(name.clone());
            }
            graph.depends.insert(name.clone(), deps);
        }
        graph.find_cycles();
        graph
    }

    /// Whether `name` is in the index.
    #[must_use]
    pub fn contains(&self, name: &str) -> bool {
        self.depends.contains_key(name)
    }

    /// Direct dependencies of `name`; `None` when it isn't in the index.
    #[must_use]
    pub fn depends(&self, name: &str) -> Option<&[String]> {
        self.depends.get(name).map(Vec::as_slice)
    }

    /// Modules listing `name` directly, sorted.
    #[must_use]
    pub fn used_by(&self, name: &str) -> Vec<String> {
        self.used_by
            .get(name)
            .map(|s| s.iter().cloned().collect())
            .unwrap_or_default()
    }

    /// Every module needing `name`, directly or not, sorted (not `name`
    /// itself, even in a cycle).
    #[must_use]
    pub fn used_by_all(&self, name: &str) -> Vec<String> {
        let mut seen: BTreeSet<&str> = BTreeSet::new();
        let mut todo: Vec<&str> = vec![name];
        while let Some(n) = todo.pop() {
            for user in self.used_by.get(n).into_iter().flatten() {
                if seen.insert(user) {
                    todo.push(user);
                }
            }
        }
        seen.remove(name);
        seen.into_iter().map(str::to_owned).collect()
    }

    /// Why `name` can't be loaded as a dependency, if it can't.
    #[must_use]
    pub fn problem(&self, name: &str) -> Option<DependencyProblem> {
        if self.depends.contains_key(name) {
            self.unusable.get(name).copied()
        } else {
            Some(DependencyProblem::Missing)
        }
    }

    /// Dependencies of `name`, direct or not, that can't be loaded.
    #[must_use]
    pub fn problems(&self, name: &str) -> BTreeMap<String, DependencyProblem> {
        let mut out = BTreeMap::new();
        let mut seen: BTreeSet<&str> = BTreeSet::from([name]);
        let mut todo: Vec<&str> = vec![name];
        while let Some(n) = todo.pop() {
            for d in self.depends.get(n).into_iter().flatten() {
                if !seen.insert(d) {
                    continue;
                }
                if let Some(p) = self.problem(d) {
                    out.insert(d.clone(), p);
                }
                todo.push(d);
            }
        }
        out
    }

    /// Whether `name` is part of a dependency cycle.
    #[must_use]
    pub fn in_cycle(&self, name: &str) -> bool {
        self.in_cycle.contains(name)
    }

    /// Every dependency cycle: the modules of each, sorted by name.
    #[must_use]
    pub fn cycles(&self) -> &[Vec<String>] {
        &self.cycles
    }

    /// What the module browser shows for `name`; `None` when it isn't in
    /// the index.
    #[must_use]
    pub fn summary(&self, name: &str) -> Option<ModuleDependencies> {
        let depends = self.depends(name)?.to_vec();
        Some(ModuleDependencies {
            depends,
            used_by: self.used_by(name),
            used_by_all: self.used_by_all(name),
            problems: self.problems(name),
            in_cycle: self.in_cycle(name),
        })
    }

    /// `name`'s `depends` tree; `None` when it isn't in the index. A module
    /// shown once is marked `repeated` the next time, and one that is its
    /// own ancestor is marked `cycle`; neither is expanded again.
    #[must_use]
    pub fn tree(&self, name: &str) -> Option<DependencyTree> {
        if !self.contains(name) {
            return None;
        }
        let mut walk = TreeWalk {
            graph: self,
            shown: BTreeSet::new(),
            path: Vec::new(),
            nodes: 0,
            truncated: false,
        };
        let root = walk.node(name);
        Some(DependencyTree {
            root,
            truncated: walk.truncated,
        })
    }

    /// Tarjan's strongly connected components; a component of several
    /// modules, or one module depending on itself, is a cycle.
    fn find_cycles(&mut self) {
        struct State<'a> {
            depends: &'a BTreeMap<String, Vec<String>>,
            index: HashMap<&'a str, usize>,
            low: HashMap<&'a str, usize>,
            stack: Vec<&'a str>,
            on_stack: BTreeSet<&'a str>,
            next: usize,
            out: Vec<Vec<String>>,
        }
        // Iterative, so a long chain can't overflow the stack: each frame is
        // a module and how many of its dependencies were looked at.
        fn visit<'a>(s: &mut State<'a>, start: &'a str) {
            let depends: &'a BTreeMap<String, Vec<String>> = s.depends;
            let mut frames: Vec<(&'a str, usize)> = vec![(start, 0)];
            s.index.insert(start, s.next);
            s.low.insert(start, s.next);
            s.next += 1;
            s.stack.push(start);
            s.on_stack.insert(start);
            while let Some(&mut (v, ref mut i)) = frames.last_mut() {
                let deps = depends.get(v).map_or(&[][..], Vec::as_slice);
                if let Some(w) = deps.get(*i) {
                    *i += 1;
                    let w = w.as_str();
                    if !depends.contains_key(w) {
                        continue;
                    }
                    if !s.index.contains_key(w) {
                        s.index.insert(w, s.next);
                        s.low.insert(w, s.next);
                        s.next += 1;
                        s.stack.push(w);
                        s.on_stack.insert(w);
                        frames.push((w, 0));
                    } else if s.on_stack.contains(w) {
                        let low = s.low[v].min(s.index[w]);
                        s.low.insert(v, low);
                    }
                    continue;
                }
                frames.pop();
                if let Some(&(parent, _)) = frames.last() {
                    let low = s.low[parent].min(s.low[v]);
                    s.low.insert(parent, low);
                }
                if s.low[v] == s.index[v] {
                    let mut component = Vec::new();
                    while let Some(w) = s.stack.pop() {
                        s.on_stack.remove(w);
                        component.push(w.to_owned());
                        if w == v {
                            break;
                        }
                    }
                    let self_loop = deps.iter().any(|d| d == v);
                    if component.len() > 1 || self_loop {
                        component.sort();
                        s.out.push(component);
                    }
                }
            }
        }
        let mut s = State {
            depends: &self.depends,
            index: HashMap::new(),
            low: HashMap::new(),
            stack: Vec::new(),
            on_stack: BTreeSet::new(),
            next: 0,
            out: Vec::new(),
        };
        for name in self.depends.keys() {
            if !s.index.contains_key(name.as_str()) {
                visit(&mut s, name);
            }
        }
        let mut cycles = s.out;
        cycles.sort();
        self.in_cycle = cycles.iter().flatten().cloned().collect();
        self.cycles = cycles;
    }
}

struct TreeWalk<'a> {
    graph: &'a DependencyGraph,
    shown: BTreeSet<&'a str>,
    path: Vec<&'a str>,
    nodes: usize,
    truncated: bool,
}

impl<'a> TreeWalk<'a> {
    /// The node for `name`. Recursion is at most [`MAX_TREE_DEPTH`] deep.
    fn node(&mut self, name: &'a str) -> DependencyNode {
        self.nodes += 1;
        let mut node = DependencyNode {
            name: name.to_owned(),
            problem: self.graph.problem(name),
            cycle: self.path.contains(&name),
            repeated: false,
            depends: Vec::new(),
        };
        if node.cycle {
            return node;
        }
        if !self.shown.insert(name) {
            node.repeated = true;
            return node;
        }
        if self.path.len() >= MAX_TREE_DEPTH {
            self.truncated |= self.graph.depends(name).is_some_and(|d| !d.is_empty());
            return node;
        }
        self.path.push(name);
        for d in self.graph.depends(name).into_iter().flatten() {
            if self.nodes >= MAX_TREE_NODES {
                self.truncated = true;
                break;
            }
            let child = self.node(d);
            node.depends.push(child);
        }
        self.path.pop();
        node
    }
}

#[cfg(test)]
mod tests;
