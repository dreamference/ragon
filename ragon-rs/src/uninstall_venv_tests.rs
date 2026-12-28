use super::*;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::fs::symlink;

struct Home(PathBuf);

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

const SITE: &str = "lib/python3.12/site-packages";

/// A package as pip leaves it, with a module `<name>/__init__.py`, and what it needs.
fn install(venv: &Path, name: &str, needs: &[&str], asked: bool) {
    let site = venv.join(SITE);
    let info = format!("{name}-1.0.dist-info");
    write(&site.join(name).join("__init__.py"), "");
    let needs: String = needs.iter().map(|need| format!("Requires-Dist: {need}\n")).collect();
    write(&site.join(&info).join("METADATA"), &format!("Metadata-Version: 2.4\nName: {name}\n{needs}\nRequires-Dist: not-a-header\n"));
    let mut record = format!("{name}/__init__.py,sha256=x,0\n{info}/METADATA,,\n{info}/RECORD,,\n");
    if name == OURS {
        record.push_str("../../../bin/ragon-admin,sha256=x,1\n");
    }
    if asked {
        write(&site.join(&info).join("REQUESTED"), "");
        record.push_str(&format!("{info}/REQUESTED,,\n"));
    }
    write(&site.join(&info).join("RECORD"), &record);
}

/// A home with a node's venv in `venv`: `ragon-admin`, one package it needs, and pip.
fn home(name: &str) -> (Home, PathBuf) {
    let home = std::env::temp_dir().join(format!("ragon-venv-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    let venv = home.join("venv");
    write(&venv.join(CONFIG), "home = /usr/bin\nversion = 3.12.3\n");
    for made in ["bin/python3.12", "bin/activate", ADMIN] {
        write(&venv.join(made), "");
    }
    symlink("python3.12", venv.join("bin/python")).unwrap();
    symlink("lib", venv.join("lib64")).unwrap();
    std::fs::create_dir_all(venv.join("include/python3.12")).unwrap();
    install(&venv, OURS, &["Torch_Vision>=2; python_version > '3'"], true);
    install(&venv, "torch.vision", &[], false);
    install(&venv, "pip", &[], true);
    (Home(home.clone()), home.canonicalize().unwrap().join("venv"))
}

/// Removes what goes, and returns what stays under the venv, by its path in it, and what failed.
fn remove(home: &Home, venv: &Path) -> (Vec<String>, Vec<String>) {
    let survey = survey(venv, &home.0).unwrap();
    let kept = survey.kept.iter().map(|path| path.strip_prefix(venv).unwrap().display().to_string()).collect();
    let mut left = Vec::new();
    survey.remove(&mut left);
    (kept, left)
}

/// Tracker #4313: a home folder that cannot be looked at may be in the folder that would go.
#[test]
fn nothing_goes_while_the_home_folder_cannot_be_looked_at() {
    let (home, venv) = home("circle");
    let circle = home.0.join("circle");
    symlink(&circle, &circle).unwrap();
    let why = fit(&venv, &circle.join("home")).expect_err("the folder would go");
    assert!(why.contains(&circle.display().to_string()), "{why}");
    assert_eq!(fit(&venv, &home.0.join("gone")), Ok(venv), "a home that is not there is in no folder");
}

#[test]
fn a_venv_of_the_installers_goes_whole() {
    let (home, venv) = home("whole");
    // What Python compiled as it ran is in no list.
    write(&venv.join(SITE).join("dreamference/__pycache__/__init__.cpython-312.pyc"), "");
    assert_eq!(remove(&home, &venv), (vec![], vec![]));
    assert!(is_absent(&venv));
    assert_eq!(remove(&home, &venv), (vec![], vec![]), "nothing is there the second time");
}

#[test]
fn what_is_not_the_installers_stays_and_is_named() {
    let (home, venv) = home("foreign");
    write(&venv.join("notes.txt"), "mine");
    write(&venv.join("photos/one.jpg"), "mine");
    write(&venv.join("bin/mytool"), "mine");
    write(&venv.join(SITE).join("dreamference/patch.py"), "mine");
    std::fs::create_dir(venv.join("empty")).unwrap();
    let kept = ["bin/mytool", "empty", &format!("{SITE}/dreamference/patch.py"), "notes.txt", "photos"].map(str::to_string).to_vec();
    assert_eq!(remove(&home, &venv), (kept, vec![]));
    for file in ["notes.txt", "photos/one.jpg", "bin/mytool"] {
        assert_eq!(std::fs::read_to_string(venv.join(file)).unwrap(), "mine");
    }
    assert!(venv.join("empty").is_dir());
    assert!(is_absent(&venv.join(ADMIN)) && is_absent(&venv.join(CONFIG)) && is_absent(&venv.join("lib64")));
    assert!(survey(&venv, &home.0).err().unwrap().contains("not a venv"), "a second run leaves it alone");
}

/// A venv that was a person's before `ragon-admin` came into it.
#[test]
fn a_package_that_a_person_asked_for_stays_with_what_it_needs_and_its_python() {
    let (home, venv) = home("shared");
    install(&venv, "ipython", &["torch-vision", "traitlets"], true);
    install(&venv, "traitlets", &[], false);
    let (kept, left) = remove(&home, &venv);
    assert_eq!(left, Vec::<String>::new());
    let site = venv.join(SITE);
    for there in ["ipython/__init__.py", "traitlets/__init__.py", "torch.vision/__init__.py", "pip/__init__.py"] {
        assert!(site.join(there).is_file(), "{there} went; kept: {kept:?}");
    }
    assert!(venv.join("bin/python").is_symlink() && venv.join(CONFIG).is_file());
    assert!(is_absent(&venv.join(ADMIN)) && is_absent(&site.join(OURS)) && is_absent(&site.join("dreamference-1.0.dist-info")));
}

#[test]
fn no_link_is_followed_and_no_line_leads_out_of_the_folder() {
    let (home, venv) = home("links");
    let (outside, site) = (home.0.join("outside"), venv.join(SITE));
    write(&outside.join("precious"), "mine");
    symlink(&outside, site.join("linked")).unwrap();
    let record = site.join("dreamference-1.0.dist-info/RECORD");
    let lines = std::fs::read_to_string(&record).unwrap();
    let full = outside.join("precious");
    std::fs::write(&record, format!("{lines}linked/precious,,\n../../../../outside/precious,,\n{},,\n", full.display())).unwrap();
    assert_eq!(remove(&home, &venv), (vec![format!("{SITE}/linked")], vec![]));
    assert_eq!(std::fs::read_to_string(full).unwrap(), "mine");
}

#[test]
fn a_folder_without_proof_stays_whole() {
    let (home, venv) = home("proof");
    let why = |folder: &Path| survey(folder, &home.0).err().expect("the folder was taken for the venv");
    let link = home.0.join("link");
    symlink(&venv, &link).unwrap();
    assert!(why(&link).contains("a link"));
    assert!(why(Path::new("venv")).contains("full path"));
    assert!(why(&home.0).contains("home folder"));
    assert!(why(Path::new("/")).contains("home folder"));
    assert!(why(&venv.join(CONFIG)).contains("not a folder"));
    // A venv that is the home folder itself.
    assert!(survey(&venv, &venv).err().unwrap().contains("home folder"));
    // A checkout's `pip install -e`.
    let url = venv.join(SITE).join("dreamference-1.0.dist-info/direct_url.json");
    write(&url, r#"{"dir_info": {"editable": true}, "url": "file:///home/u/ragon"}"#);
    assert!(why(&venv).contains("checkout"));
    std::fs::remove_file(url).unwrap();
    std::fs::remove_dir_all(venv.join(SITE).join("dreamference-1.0.dist-info")).unwrap();
    assert!(why(&venv).contains("no such package"));
    std::fs::remove_file(venv.join(CONFIG)).unwrap();
    assert!(why(&venv).contains("not a venv"));
}

#[cfg(target_os = "linux")]
#[test]
fn a_mount_point_is_seen() {
    assert!(is_mount_point(Path::new("/proc")));
    let (home, venv) = home("mount");
    assert!(!is_mount_point(&venv), "{}", home.0.display());
}

/// What says whose the folder is stays with a file that would not go, so the next run finishes.
#[test]
fn a_file_that_cannot_go_leaves_the_proof_for_the_next_run() {
    let (home, venv) = home("stuck");
    let stuck = venv.join(SITE).join("torch.vision");
    let mode = |mode| std::fs::set_permissions(&stuck, std::fs::Permissions::from_mode(mode)).unwrap();
    mode(0o555);
    if std::fs::write(stuck.join("probe"), "").is_ok() {
        return mode(0o755); // root writes everywhere
    }
    let (_, left) = remove(&home, &venv);
    mode(0o755);
    assert!(left.len() == 1 && left[0].contains("torch.vision/__init__.py"), "{left:?}");
    assert!(venv.join(CONFIG).is_file() && is_absent(&venv.join(ADMIN)));
    assert_eq!(remove(&home, &venv), (vec![], vec![]));
    assert!(is_absent(&venv));
}

#[test]
fn a_line_of_a_record_is_csv() {
    assert_eq!(listed("a/b.py,sha256=x,12"), "a/b.py");
    assert_eq!(listed(r#""a/b,c ""d"".py",sha256=x,12"#), r#"a/b,c "d".py"#);
    assert_eq!(plain("Torch_Vision.-x"), "torch-vision-x");
}

#[test]
fn of_a_set_ups_folder_only_its_own_names_go() {
    let (home, venv) = home("trees");
    let install = venv.with_file_name("ragon");
    for (tree, names) in TREES {
        let folder = install.join(tree);
        for name in names {
            let entry = folder.join(name);
            write(&if REPLACED.contains(name) { entry.join("deep/file") } else { entry }, "ragon-code");
        }
        if tree == "lib/ragon-docs" {
            write(&folder.join(".libpdfium.so.pin"), "");
            write(&folder.join(".ragon-docs-x1y2"), "");
        }
        let mut left = Vec::new();
        super::tree(&folder, names, &home.0).unwrap().remove(&mut left);
        assert!(left.is_empty() && is_absent(&folder), "{tree}: {left:?}");

        write(&folder.join(names[0]), "ragon-code");
        write(&folder.join("mine/file"), "mine");
        let survey = super::tree(&folder, names, &home.0).unwrap();
        assert_eq!(survey.kept, [folder.join("mine")]);
        survey.remove(&mut left);
        assert!(left.is_empty() && is_absent(&folder.join(names[0])) && folder.join("mine/file").is_file(), "{tree}: {left:?}");
        std::fs::remove_dir_all(&folder).unwrap();
        symlink(&home.0, &folder).unwrap();
        assert!(super::tree(&folder, names, &home.0).is_err_and(|why| why.contains("a link")));
    }
    let project = install.join("indexers");
    std::fs::remove_file(&project).unwrap();
    write(&project.join("package.json"), r#"{"name": "another project"}"#);
    assert!(super::tree(&project, TREES[0].1, &home.0).is_err_and(|why| why.contains("not Ragon's")));
}

#[cfg(target_os = "linux")]
#[test]
fn a_tree_with_a_mount_below_it_stays() {
    let (home, venv) = home("nested-mount");
    let indexers = venv.with_file_name("ragon").join("indexers");
    let modules = indexers.join("node_modules");
    let mount = modules.join("mounted folder");
    let sentinel = mount.join("keep.txt");
    write(&sentinel, "outside the install");
    let mount_point = mount.to_str().unwrap().replace(' ', r"\040");
    let mountinfo = format!("42 41 0:32 / {mount_point} rw - tmpfs tmpfs rw\n");
    let mut left = Vec::new();

    super::tree(&indexers, TREES[0].1, &home.0)
        .unwrap()
        .remove_with_mounts(&mut left, Ok(mountinfo));

    assert_eq!(
        std::fs::read_to_string(&sentinel).ok().as_deref(),
        Some("outside the install"),
        "uninstall deleted the file beneath the mount",
    );
    assert!(left.iter().any(|entry| entry.starts_with(&modules.display().to_string())), "{left:?}");
}
