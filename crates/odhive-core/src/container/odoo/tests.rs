use std::os::unix::net::UnixListener;

use super::*;
use crate::container::LABEL_ROLE;

type Break = (&'static str, Box<dyn Fn(&mut Value)>);

fn v(major: u8) -> OdooVersion {
    OdooVersion::new(major, 0, false).unwrap()
}

fn plan(root: &Path) -> MountPlan {
    MountPlan {
        source: root.join("sources/19.0"),
        addons: vec![root.join("p/addons"), root.join("p/enterprise")],
        data: root.join("p/data"),
        conf: Some(root.join("p/instances/main/odoo.conf")),
    }
}

fn spec(root: &Path) -> OdooContainerSpec {
    OdooContainerSpec {
        project: "shop".into(),
        instance: Some("main".into()),
        image: image_tag(&IMAGES[0], Arch::Amd64),
        odoo_major: 19,
        user: user_plan(EngineKind::Podman, Some(true), 1000, 1000),
        mounts: plan(root),
        ports: Some((8100, 8101)),
        network: None,
        cmd: vec![
            "python3".into(),
            "/odhive/source/odoo-bin".into(),
            "-c".into(),
            CONF_TARGET.into(),
        ],
        env: BTreeMap::new(),
    }
}

#[test]
fn every_supported_odoo_has_an_image_whose_python_it_accepts() {
    for major in [19, 20] {
        let img = image(v(major)).expect("image for every supported major");
        assert!(
            python_fits(img, v(major)),
            "Odoo {major} vs Python {:?}",
            img.python
        );
        assert!(img.base_digest.starts_with("sha256:"));
        assert_eq!(img.base_digest.len(), 7 + 64);
        assert!(img.base_tag.starts_with(&img.python_label()));
        assert!(img.base_tag.ends_with("-slim-bookworm"));
    }
    assert_eq!(image(v(19)).unwrap().python, (3, 12));
    assert_eq!(image(v(20)).unwrap().python, (3, 13));
}

#[test]
fn the_dockerfile_is_pinned_and_runs_no_shell() {
    for img in IMAGES {
        for arch in [Arch::Amd64, Arch::Arm64] {
            let df = dockerfile(img, arch);
            assert!(df.contains(&format!("FROM {BASE_REPO}@sha256:")), "{df}");
            let wk = WKHTMLTOPDF.iter().find(|w| w.arch == arch).unwrap();
            assert!(df.contains(wk.sha256));
            assert!(df.contains(wk.url));
            assert!(wk.url.starts_with("https://"));
            assert!(wk.url.contains(arch.debian()));
            assert_eq!(wk.sha256.len(), 64);
            // Every RUN is the exec (JSON array) form: no `/bin/sh -c`.
            for line in df.lines().filter(|l| l.starts_with("RUN ")) {
                let argv: Vec<String> = serde_json::from_str(&line[4..]).expect("exec form");
                assert_eq!(argv[0], "python3");
            }
            assert!(!df.contains("curl") && !df.contains("| sh") && !df.contains("sh -c"));
            assert!(df.contains("io.odhive.managed=\"true\""));
        }
    }
}

#[test]
fn the_build_script_checks_the_download_and_uses_no_shell() {
    assert!(BUILD_PY.contains("hashlib.sha256"));
    assert!(BUILD_PY.contains("https://"));
    assert!(!BUILD_PY.contains("shell=True"));
    assert!(!BUILD_PY.contains("os.system"));
    // The venv volume's mount point is writable for the host uid.
    assert!(BUILD_PY.contains(&format!("VENV = \"{VENV_TARGET}\"")));
    assert!(BUILD_PY.contains("os.chmod(VENV, 0o1777)"));
}

#[test]
fn the_image_tag_follows_the_build_context() {
    let a = image_tag(&IMAGES[0], Arch::Amd64);
    assert!(a.starts_with("localhost/odhive-odoo:19-"));
    assert_eq!(a.len(), "localhost/odhive-odoo:19-".len() + 12);
    assert_eq!(a, image_tag(&IMAGES[0], Arch::Amd64));
    assert_ne!(a, image_tag(&IMAGES[0], Arch::Arm64));
    assert!(image_tag(&IMAGES[1], Arch::Amd64).starts_with("localhost/odhive-odoo:20-"));
    // Names and contents both count.
    assert_ne!(
        context_hash(&[("a", "bc".into())]),
        context_hash(&[("ab", "c".into())])
    );
}

#[test]
fn engine_architectures() {
    assert_eq!(Arch::from_engine("amd64"), Some(Arch::Amd64));
    assert_eq!(Arch::from_engine("x86_64"), Some(Arch::Amd64));
    assert_eq!(Arch::from_engine("aarch64"), Some(Arch::Arm64));
    assert_eq!(Arch::from_engine("ppc64le"), None);
}

#[test]
fn the_container_runs_as_the_host_user() {
    let p = user_plan(EngineKind::Podman, Some(true), 1000, 100);
    assert_eq!(p.user, "1000:100");
    assert_eq!(p.userns_mode, Some("keep-id"));
    let d = user_plan(EngineKind::Docker, Some(false), 1000, 100);
    assert_eq!(d.user, "1000:100");
    assert_eq!(d.userns_mode, None);
    let dr = user_plan(EngineKind::Docker, Some(true), 1000, 100);
    assert_eq!(dr.user, "0:0", "rootless Docker's root is the host user");
    let unknown = user_plan(EngineKind::Docker, None, 1000, 100);
    assert_eq!(unknown.user, "1000:100");
}

#[test]
fn the_create_body_is_hardened() {
    let dir = tempfile::tempdir().unwrap();
    let body = create_body(&spec(dir.path())).unwrap();
    check_safe(&body).unwrap();
    let host = &body["HostConfig"];
    assert_eq!(host["Privileged"], false);
    assert_eq!(host["CapDrop"], json!(["ALL"]));
    assert_eq!(host["ReadonlyRootfs"], true);
    assert_eq!(host["UsernsMode"], "keep-id");
    assert_eq!(host["NetworkMode"], "bridge");
    assert_eq!(body["User"], "1000:1000");
    assert_eq!(body["Labels"]["io.odhive.managed"], "true");
    assert_eq!(body["Labels"][LABEL_ROLE], ROLE_ODOO);
    assert_eq!(body["Labels"][LABEL_PROJECT], "shop");
    assert_eq!(body["Labels"][LABEL_INSTANCE], "main");
    for (port, host_port) in [("8069/tcp", "8100"), ("8072/tcp", "8101")] {
        assert_eq!(
            host["PortBindings"][port],
            json!([{ "HostIp": "127.0.0.1", "HostPort": host_port }])
        );
    }
    let text = body.to_string();
    assert!(!text.contains(".sock"), "no engine socket mounted: {text}");
}

#[test]
fn mounts_are_read_only_where_they_should_be() {
    let dir = tempfile::tempdir().unwrap();
    let mounts = plan(dir.path()).mounts("shop").unwrap();
    let by_target = |t: &str| mounts.iter().find(|m| m["Target"] == t).unwrap().clone();
    assert_eq!(by_target(SOURCE_TARGET)["ReadOnly"], true);
    assert_eq!(by_target(CONF_TARGET)["ReadOnly"], true);
    assert_eq!(by_target("/odhive/addons/0")["ReadOnly"], false);
    assert_eq!(by_target("/odhive/addons/1")["ReadOnly"], false);
    assert_eq!(by_target(DATA_TARGET)["ReadOnly"], false);
    let venv = by_target(VENV_TARGET);
    assert_eq!(venv["Type"], "volume");
    assert_eq!(venv["Source"], "odhive-odoo-shop-venv");
}

#[test]
fn tool_containers_publish_no_port_and_mount_no_conf() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = spec(dir.path());
    s.instance = None;
    s.ports = None;
    s.mounts.conf = None;
    let body = create_body(&s).unwrap();
    check_safe(&body).unwrap();
    assert!(body["HostConfig"].get("PortBindings").is_none());
    assert!(body["Labels"].get(LABEL_INSTANCE).is_none());
    assert!(
        !body["HostConfig"]["Mounts"]
            .to_string()
            .contains(CONF_TARGET)
    );
}

#[test]
fn refused_networks_and_commands() {
    let dir = tempfile::tempdir().unwrap();
    for net in ["host", "none", "container:abc"] {
        let mut s = spec(dir.path());
        s.network = Some(net.into());
        assert!(create_body(&s).is_err(), "{net}");
    }
    let mut s = spec(dir.path());
    s.network = Some("odhive-pg-shop".into());
    assert_eq!(
        create_body(&s).unwrap()["HostConfig"]["NetworkMode"],
        "odhive-pg-shop"
    );
    s.cmd.clear();
    assert!(create_body(&s).is_err());
}

#[test]
fn check_safe_reads_no_new_privileges_as_engines_report_it() {
    let dir = tempfile::tempdir().unwrap();
    let mut body = create_body(&spec(dir.path())).unwrap();
    for opt in ["no-new-privileges:true", "no-new-privileges=true"] {
        body["HostConfig"]["SecurityOpt"] = json!(["label=disable", opt]);
        check_safe(&body).unwrap();
    }
    body["HostConfig"]["SecurityOpt"] = json!(["no-new-privileges:false"]);
    assert!(check_safe(&body).is_err());
}

#[test]
fn check_safe_refuses_each_broken_rule() {
    let dir = tempfile::tempdir().unwrap();
    let good = create_body(&spec(dir.path())).unwrap();
    let breaks: Vec<Break> = vec![
        (
            "privileged",
            Box::new(|b| b["HostConfig"]["Privileged"] = json!(true)),
        ),
        (
            "host net",
            Box::new(|b| b["HostConfig"]["NetworkMode"] = json!("host")),
        ),
        (
            "no drop",
            Box::new(|b| b["HostConfig"]["CapDrop"] = json!([])),
        ),
        (
            "cap add",
            Box::new(|b| b["HostConfig"]["CapAdd"] = json!(["SYS_ADMIN"])),
        ),
        (
            "no nnp",
            Box::new(|b| b["HostConfig"]["SecurityOpt"] = json!([])),
        ),
        (
            "rw root",
            Box::new(|b| b["HostConfig"]["ReadonlyRootfs"] = json!(false)),
        ),
        (
            "wide port",
            Box::new(|b| {
                b["HostConfig"]["PortBindings"]["8069/tcp"][0]["HostIp"] = json!("0.0.0.0");
            }),
        ),
        (
            "empty host ip",
            Box::new(|b| {
                b["HostConfig"]["PortBindings"]["8069/tcp"][0]["HostIp"] = json!("");
            }),
        ),
        (
            "socket mount",
            Box::new(|b| {
                b["HostConfig"]["Mounts"]
                    .as_array_mut()
                    .unwrap()
                    .push(json!({"Type": "bind", "Source": "/run/user/1000/podman/podman.sock", "Target": "/s"}));
            }),
        ),
        (
            "binds",
            Box::new(|b| b["HostConfig"]["Binds"] = json!(["/var/run/docker.sock:/s"])),
        ),
        (
            "odd bind",
            Box::new(|b| b["HostConfig"]["Binds"] = json!([":/s"])),
        ),
        (
            "bind not a string",
            Box::new(|b| b["HostConfig"]["Binds"] = json!([1])),
        ),
        (
            "volume name with a slash part",
            Box::new(|b| b["HostConfig"]["Binds"] = json!(["../x:/s"])),
        ),
        (
            "inspect mount",
            Box::new(|b| {
                b["Mounts"] = json!([{"Type": "bind", "Source": "/var/run/docker.sock", "Destination": "/s"}]);
            }),
        ),
        (
            "podman drop list short",
            Box::new(|b| b["HostConfig"]["CapDrop"] = json!(["CAP_CHOWN", "CAP_KILL"])),
        ),
        (
            "effective caps",
            Box::new(|b| b["EffectiveCaps"] = json!(["CAP_NET_RAW"])),
        ),
        (
            "host pid",
            Box::new(|b| b["HostConfig"]["PidMode"] = json!("host")),
        ),
        (
            "host ipc",
            Box::new(|b| b["HostConfig"]["IpcMode"] = json!("host")),
        ),
        (
            "host uts",
            Box::new(|b| b["HostConfig"]["UTSMode"] = json!("host")),
        ),
        (
            "another container's pid",
            Box::new(|b| b["HostConfig"]["PidMode"] = json!("container:abc")),
        ),
        (
            "host device",
            Box::new(|b| {
                b["HostConfig"]["Devices"] = json!([{"PathOnHost": "/dev/sda", "PathInContainer": "/dev/sda", "CgroupPermissions": "rwm"}]);
            }),
        ),
        (
            "bounding caps",
            Box::new(|b| b["HostConfig"]["BoundingCaps"] = json!(["CAP_SYS_ADMIN"])),
        ),
    ];
    for (name, f) in breaks {
        let mut b = good.clone();
        f(&mut b);
        assert!(check_safe(&b).is_err(), "{name} should be refused");
    }
}

#[test]
fn bind_sources_are_checked() {
    for bad in [
        "relative/path",
        "/",
        "/home/u/../../etc",
        "/run/user/1000/podman/podman.sock",
        "/var/run/docker.sock",
        "/etc",
        "/proc/self",
        "/usr/lib",
        "/run/media",
        "/run/media/dev",
        "/run/mediax/dev/disk",
        "/run/media/../user/1000/podman",
    ] {
        assert!(check_bind_source(Path::new(bad)).is_err(), "{bad}");
    }
    // Folders on a disk mounted under /run/media/<user>/<volume> are fine.
    for good in ["/run/media/dev/disk", "/run/media/dev/disk/work/odhive"] {
        check_bind_source(Path::new(good)).unwrap();
    }
    let dir = tempfile::tempdir().unwrap();
    check_bind_source(dir.path()).unwrap();
    // A socket anywhere is refused, also one OdHive did not expect.
    let sock = dir.path().join("engine.sock");
    let _l = UnixListener::bind(&sock).unwrap();
    assert!(check_bind_source(&sock).is_err());
    // A link to a system folder is refused.
    let link = dir.path().join("etc-link");
    std::os::unix::fs::symlink("/etc", &link).unwrap();
    assert!(check_bind_source(&link).is_err());
}

#[test]
fn a_mount_plan_with_a_refused_folder_builds_no_body() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = spec(dir.path());
    s.mounts.addons.push(PathBuf::from("/var/run"));
    assert!(create_body(&s).is_err());
}

#[test]
fn paths_map_back_to_the_host() {
    let root = Path::new("/home/dev/odhive");
    let map = plan(root).path_map();
    assert_eq!(
        map.to_host(Path::new("/odhive/addons/1/sale_custom/models/sale.py")),
        Some(root.join("p/enterprise/sale_custom/models/sale.py"))
    );
    assert_eq!(
        map.to_host(Path::new("/odhive/source/odoo/models.py")),
        Some(root.join("sources/19.0/odoo/models.py"))
    );
    assert_eq!(
        map.to_host(Path::new("/odhive/venv/lib/python3.12/x.py")),
        None
    );
    assert_eq!(
        map.to_host(Path::new("/usr/local/lib/python3.12/json/__init__.py")),
        None
    );
    // Component boundaries: `/odhive/addons/10` is not under `/odhive/addons/1`.
    assert_eq!(map.to_host(Path::new("/odhive/addons/10/x.py")), None);
    assert_eq!(
        map.to_host(Path::new("/odhive/addons/1/../../source/x")),
        None
    );
    let host = root.join("p/addons/my_mod/__manifest__.py");
    let inside = map.to_container(&host).unwrap();
    assert_eq!(inside, Path::new("/odhive/addons/0/my_mod/__manifest__.py"));
    assert_eq!(map.to_host(&inside), Some(host));
}

#[test]
fn nested_mounts_pick_the_longest_match() {
    let map = MountPlan {
        source: "/w/src".into(),
        addons: vec!["/w/src/extra".into()],
        data: "/w/data".into(),
        conf: None,
    }
    .path_map();
    assert_eq!(
        map.to_container(Path::new("/w/src/extra/m/x.py")),
        Some(PathBuf::from("/odhive/addons/0/m/x.py"))
    );
    assert_eq!(
        map.to_container(Path::new("/w/src/odoo/x.py")),
        Some(PathBuf::from("/odhive/source/odoo/x.py"))
    );
    // A mount itself maps without a trailing `/` (it ends up in odoo.conf).
    assert_eq!(
        map.to_container(Path::new("/w/data")),
        Some(PathBuf::from("/odhive/data"))
    );
    assert_eq!(
        map.to_container(Path::new("/w/data"))
            .unwrap()
            .to_string_lossy(),
        "/odhive/data"
    );
    assert_eq!(
        map.to_host(Path::new("/odhive/addons/0"))
            .unwrap()
            .to_string_lossy(),
        "/w/src/extra"
    );
}

#[test]
fn names() {
    assert_eq!(venv_volume_name("shop"), "odhive-odoo-shop-venv");
    assert_eq!(
        instance_container_name("shop", "main"),
        "odhive-odoo-shop-main"
    );
}

/// Podman's compatible inspect of a container created with `CapDrop: ALL`
/// and `Mounts`: the dropped default capabilities by name, every mount
/// again as `Binds`, empty capability sets.
#[test]
fn check_safe_reads_podmans_inspect() {
    let dir = tempfile::tempdir().unwrap();
    let mut body = create_body(&spec(dir.path())).unwrap();
    let caps: Vec<String> = crate::container::odoo::PODMAN_DEFAULT_CAPS
        .iter()
        .map(|c| format!("CAP_{c}"))
        .collect();
    body["HostConfig"]["CapDrop"] = json!(caps);
    body["HostConfig"]["CapAdd"] = json!([]);
    let src = dir.path().display().to_string();
    body["HostConfig"]["Binds"] = json!([
        format!("{src}:/odhive/data:rw,rprivate,rbind"),
        "odhive-odoo-shop-venv:/odhive/venv:rw,rprivate,nosuid,nodev,rbind",
    ]);
    body["Mounts"] = json!([
        {"Type": "bind", "Source": src, "Destination": "/odhive/data"},
        {"Type": "volume", "Name": "odhive-odoo-shop-venv", "Source": "/home/u/.local/share/containers/storage/volumes/x/_data", "Destination": "/odhive/venv"},
    ]);
    body["EffectiveCaps"] = json!([]);
    body["BoundingCaps"] = json!([]);
    body["HostConfig"]["PidMode"] = json!("private");
    body["HostConfig"]["IpcMode"] = json!("shareable");
    body["HostConfig"]["UTSMode"] = json!("private");
    body["HostConfig"]["Devices"] = json!([]);
    check_safe(&body).unwrap();
    // Lower case, without the prefix, as other versions may write them.
    let caps: Vec<String> = crate::container::odoo::PODMAN_DEFAULT_CAPS
        .iter()
        .map(|c| c.to_ascii_lowercase())
        .collect();
    body["HostConfig"]["CapDrop"] = json!(caps);
    check_safe(&body).unwrap();
}

/// Docker's inspect of a container OdHive made: its own namespaces written as
/// `""` / `private`, no devices (`[]` or `null`).
#[test]
fn check_safe_reads_dockers_namespace_modes() {
    let dir = tempfile::tempdir().unwrap();
    let mut body = create_body(&spec(dir.path())).unwrap();
    body["HostConfig"]["PidMode"] = json!("");
    body["HostConfig"]["IpcMode"] = json!("private");
    body["HostConfig"]["UTSMode"] = json!("");
    body["HostConfig"]["Devices"] = json!([]);
    check_safe(&body).unwrap();
    body["HostConfig"]["Devices"] = Value::Null;
    check_safe(&body).unwrap();
}
