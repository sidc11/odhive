use std::fs;
use std::path::PathBuf;

use super::*;
use crate::modules::index::{AutoInstall, ManifestInfo, ModuleIndex, ModuleSource, addons_folders};

fn module(name: &str, depends: &[&str]) -> IndexedModule {
    IndexedModule {
        technical_name: name.into(),
        path: PathBuf::from("/addons").join(name),
        source: ModuleSource::Custom,
        manifest: Some(ManifestInfo {
            name: name.into(),
            version: "1.0".into(),
            summary: String::new(),
            category: "Uncategorized".into(),
            depends: depends.iter().map(|d| (*d).to_owned()).collect(),
            license: "LGPL-3".into(),
            auto_install: AutoInstall::Flag(false),
            application: false,
            installable: true,
        }),
        error: None,
        shadowed: vec![],
    }
}

fn names(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| (*s).to_owned()).collect()
}

fn shop() -> Vec<IndexedModule> {
    vec![
        module("base", &[]),
        module("mail", &[]),
        module("product", &["mail"]),
        module("sale", &["product", "mail"]),
        module("shop", &["sale", "website"]),
        module("shop_extra", &["shop"]),
    ]
}

#[test]
fn an_empty_depends_means_base_like_odoo() {
    assert_eq!(
        effective_depends("base", &names(&["x"])),
        Vec::<String>::new()
    );
    assert_eq!(effective_depends("mail", &[]), names(&["base"]));
    assert_eq!(
        effective_depends("sale", &names(&["product", "mail", "product"])),
        names(&["product", "mail"])
    );
    let g = DependencyGraph::new(&shop());
    assert_eq!(g.depends("mail"), Some(&names(&["base"])[..]));
    assert_eq!(g.depends("base"), Some(&[][..]));
    assert_eq!(g.depends("nope"), None);
}

#[test]
fn used_by_lists_direct_and_all_users() {
    let g = DependencyGraph::new(&shop());
    assert_eq!(g.used_by("mail"), names(&["product", "sale"]));
    assert_eq!(
        g.used_by_all("mail"),
        names(&["product", "sale", "shop", "shop_extra"])
    );
    assert_eq!(g.used_by("shop_extra"), Vec::<String>::new());
    assert_eq!(g.used_by_all("base").len(), 5);
}

#[test]
fn missing_and_unusable_dependencies_are_flagged_through_the_tree() {
    let mut modules = shop();
    let mut broken = module("legacy", &[]);
    broken.manifest = None;
    broken.error = Some("unreadable".into());
    let mut off = module("old", &[]);
    if let Some(m) = off.manifest.as_mut() {
        m.installable = false;
    }
    modules.push(broken);
    modules.push(off);
    modules.push(module("report", &["legacy", "old"]));
    let g = DependencyGraph::new(&modules);

    assert_eq!(g.problem("website"), Some(DependencyProblem::Missing));
    assert_eq!(g.problem("legacy"), Some(DependencyProblem::Unreadable));
    assert_eq!(g.problem("old"), Some(DependencyProblem::NotInstallable));
    assert_eq!(g.problem("sale"), None);

    // Through `shop`, not only direct ones.
    assert_eq!(
        g.problems("shop_extra"),
        BTreeMap::from([("website".to_owned(), DependencyProblem::Missing)])
    );
    assert_eq!(g.problems("sale"), BTreeMap::new());
    assert_eq!(g.problems("report").len(), 2);

    let s = g.summary("shop").expect("in index");
    assert_eq!(s.depends, names(&["sale", "website"]));
    assert_eq!(s.used_by, names(&["shop_extra"]));
    assert_eq!(s.problems.len(), 1);
    assert!(!s.in_cycle);
    assert!(g.summary("website").is_none());
}

#[test]
fn the_tree_marks_problems_and_does_not_repeat_branches() {
    let g = DependencyGraph::new(&shop());
    let t = g.tree("shop").expect("tree");
    assert!(!t.truncated);
    let root = &t.root;
    assert_eq!(root.name, "shop");
    assert_eq!(
        root.depends
            .iter()
            .map(|n| n.name.as_str())
            .collect::<Vec<_>>(),
        ["sale", "website"]
    );
    let sale = &root.depends[0];
    let product = &sale.depends[0];
    assert_eq!(product.name, "product");
    let mail = &product.depends[0];
    assert_eq!(mail.name, "mail");
    assert!(!mail.repeated);
    assert_eq!(mail.depends[0].name, "base");
    // `mail` again under `sale`: shown, not expanded.
    let mail_again = &sale.depends[1];
    assert!(mail_again.repeated);
    assert!(mail_again.depends.is_empty());
    let website = &root.depends[1];
    assert_eq!(website.problem, Some(DependencyProblem::Missing));
    assert!(g.tree("website").is_none());
}

#[test]
fn cycles_are_found_and_the_tree_stops_at_them() {
    let mut modules = shop();
    modules.push(module("a", &["b"]));
    modules.push(module("b", &["c"]));
    modules.push(module("c", &["a", "mail"]));
    modules.push(module("d", &["a"]));
    modules.push(module("me", &["me"]));
    let g = DependencyGraph::new(&modules);

    assert_eq!(g.cycles(), [names(&["a", "b", "c"]), names(&["me"])]);
    assert!(g.in_cycle("b"));
    assert!(g.in_cycle("me"));
    assert!(!g.in_cycle("d"));
    assert!(!g.in_cycle("mail"));
    assert_eq!(g.used_by_all("a"), names(&["b", "c", "d"]));

    let t = g.tree("d").expect("tree");
    let a = &t.root.depends[0];
    let c = &a.depends[0].depends[0];
    assert_eq!(c.name, "c");
    assert!(c.depends[0].cycle);
    assert_eq!(c.depends[0].name, "a");
    assert!(c.depends[0].depends.is_empty());
    assert_eq!(c.depends[1].name, "mail");
    assert!(g.summary("a").expect("a").in_cycle);
}

#[test]
fn a_long_chain_is_cut_and_cycle_search_does_not_overflow() {
    let n = 20_000;
    let mut modules: Vec<IndexedModule> = (0..n)
        .map(|i| {
            let name = format!("m{i:05}");
            let next = format!("m{:05}", i + 1);
            if i + 1 == n {
                module(&name, &["m00000"])
            } else {
                module(&name, &[next.as_str()])
            }
        })
        .collect();
    modules.push(module("base", &[]));
    let g = DependencyGraph::new(&modules);
    assert_eq!(g.cycles().len(), 1);
    assert_eq!(g.cycles()[0].len(), n);

    let t = g.tree("m00000").expect("tree");
    assert!(t.truncated);
    let mut depth = 0;
    let mut node = &t.root;
    while let Some(child) = node.depends.first() {
        depth += 1;
        node = child;
    }
    assert_eq!(depth, MAX_TREE_DEPTH);
}

#[test]
fn a_wide_tree_stops_at_the_node_limit() {
    let wide: Vec<String> = (0..MAX_TREE_NODES + 10).map(|i| format!("w{i}")).collect();
    let refs: Vec<&str> = wide.iter().map(String::as_str).collect();
    let mut modules = vec![module("base", &[]), module("top", &refs)];
    modules.extend(refs.iter().map(|w| module(w, &["base"])));
    let g = DependencyGraph::new(&modules);
    let t = g.tree("top").expect("tree");
    assert!(t.truncated);
    assert!(t.root.depends.len() < MAX_TREE_NODES);
}

#[test]
fn the_graph_follows_a_scanned_tree() {
    let dir = tempfile::tempdir().expect("tempdir");
    let write = |folder: &str, name: &str, manifest: &str| {
        let m = dir.path().join(folder).join(name);
        fs::create_dir_all(&m).expect("mkdir");
        fs::write(m.join("__manifest__.py"), manifest).expect("write");
    };
    write("odoo/odoo/addons", "base", "{'name': 'Base'}");
    write("odoo/addons", "sale", "{'depends': ['base']}");
    // A custom fork of `sale` loses to Odoo's: its `depends` don't count.
    write("custom", "sale", "{'depends': ['gone']}");
    write("custom", "shop", "{'depends': ['sale']}");
    let folders = addons_folders(&dir.path().join("odoo"), None, &[dir.path().join("custom")]);
    let modules = ModuleIndex::new().scan(&folders);
    let g = DependencyGraph::new(&modules);
    assert_eq!(g.depends("sale"), Some(&names(&["base"])[..]));
    assert!(g.problems("shop").is_empty());
    assert_eq!(g.used_by_all("base"), names(&["sale", "shop"]));
}

#[test]
fn trees_and_summaries_serialize_for_the_api() {
    let g = DependencyGraph::new(&shop());
    let json = serde_json::to_value(g.tree("sale").expect("tree")).expect("json");
    assert_eq!(json["truncated"], false);
    assert_eq!(json["root"]["name"], "sale");
    assert!(json["root"].get("problem").is_none());
    assert!(json["root"].get("cycle").is_none());
    assert_eq!(json["root"]["depends"][1]["repeated"], true);
    let json = serde_json::to_value(g.summary("shop").expect("s")).expect("json");
    assert_eq!(json["problems"]["website"], "missing");
    assert_eq!(json["used_by"], serde_json::json!(["shop_extra"]));
}
