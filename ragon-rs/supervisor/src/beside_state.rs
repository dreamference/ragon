//! What the service of a Windows node believes beside its state folder: the folder they lie in, the web
//! home, the sidecars' settings and their own folders. `server install` looks at them, closes them and
//! looks again, before the service runs. install.ps1 does the same to the whole tree.

use std::path::{Path, PathBuf};

use crate::sidecar_run::{Access, is_there, nobody_else_writes, only_theirs};

const BELIEVED: &str =
    "The node's service would believe what is in it. Look at it, move it away, then install again";

/// `folder`, and with `deep` all in it: nothing where there is none. A link is refused, not followed.
fn places(folder: &Path, deep: bool) -> Result<Vec<PathBuf>, String> {
    if !is_there(folder)? {
        return Ok(Vec::new());
    }
    let (mut found, mut next) = (vec![folder.to_path_buf()], 0);
    while deep && next < found.len() {
        let place = found[next].clone();
        next += 1;
        if !place.is_dir() {
            continue;
        }
        let told = |e: std::io::Error| format!("{}: {e}", place.display());
        for entry in std::fs::read_dir(&place).map_err(told)? {
            let path = entry.map_err(told)?.path();
            if is_there(&path)? {
                found.push(path);
            }
        }
    }
    Ok(found)
}

/// Whether one of `trusted` owns each of `places` and nobody else may change it. Until they are `closed`
/// a folder may admit others by what it inherits; what they made in it is theirs, and refused for that.
fn look(
    places: &[PathBuf],
    closed: bool,
    trusted: &[&str],
    rights: impl Fn(&Path) -> Result<Access, String>,
) -> Result<(), String> {
    for place in places {
        let Access {
            owner, mut aces, ..
        } = rights(place)?;
        if !closed && place.is_dir() {
            aces.clear();
        }
        only_theirs(&owner, &aces, trusted)
            .map_err(|why| format!("{}: {why}. {BELIEVED}", place.display()))?;
    }
    Ok(())
}

/// Looks at `folder`, `deep` or by itself, has `close` make and close it, and looks again.
pub fn close_between(
    folder: &Path,
    deep: bool,
    trusted: &[&str],
    rights: impl Fn(&Path) -> Result<Access, String>,
    close: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    look(&places(folder, deep)?, false, trusted, &rights)?;
    close()?;
    let now = places(folder, deep)?;
    if now.is_empty() {
        return Err(format!(
            "{}: it is gone since the install closed it",
            folder.display()
        ));
    }
    look(&now, true, trusted, &rights)
}

/// The folder that the state folder lies in: whoever may write there puts a web home or settings beside
/// it, or takes the state folder away. One that is the node's own (`ours`) is closed; another one may
/// hold other people's files, so it is refused and left alone.
pub fn close_root(
    root: &Path,
    ours: bool,
    trusted: &[&str],
    rights: impl Fn(&Path) -> Result<Access, String>,
    close: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    if !is_there(root)? {
        return Err(format!("{}: it is not there", root.display()));
    }
    let now = rights(root)?;
    let others = nobody_else_writes(&now.aces, trusted);
    if let (Err(why), false) = (&others, ours) {
        return Err(format!(
            "{}: {why}, and the node's service would believe what is put there. Give --state-dir a folder inside one that only administrators change",
            root.display()
        ));
    }
    close_between(root, false, trusted, rights, || {
        if others.is_err() { close() } else { Ok(()) }
    })
}

#[cfg(windows)]
mod on_windows {
    use super::{close_between, close_root, look, places};
    use crate::sidecar::SETTINGS_FILE;
    use crate::sidecar_run::{
        SID_ADMINISTRATORS, SID_SYSTEM, dacl_is_private, no_link_in, private_dir_args, win,
    };
    use std::path::Path;

    const SID_USERS: &str = "S-1-5-32-545";

    fn icacls(folder: &Path, args: &[&str]) -> Result<(), String> {
        let out = std::process::Command::new("icacls")
            .arg(folder)
            .args(args)
            .output()
            .map_err(|e| format!("icacls: {e}"))?;
        if out.status.success() {
            return Ok(());
        }
        Err(format!(
            "{}: icacls: {}",
            folder.display(),
            String::from_utf8_lossy(&out.stdout).trim()
        ))
    }

    /// Makes `folder` closed from its first moment, or gives the reason; one that is there stays.
    fn make(folder: &Path) -> Result<bool, String> {
        if super::is_there(folder)? {
            return Ok(false);
        }
        if let Some(above) = folder.parent() {
            std::fs::create_dir_all(above).map_err(|e| format!("{}: {e}", above.display()))?;
        }
        crate::state_renewal::make_closed(folder)
            .map(|()| true)
            .map_err(|e| format!("{}: {e}", folder.display()))
    }

    /// Closes the folder that `state_dir` lies in, and what the service reads there whatever sidecars are
    /// installed. Run before the state folder itself is closed.
    pub fn close(state_dir: &Path, account: &str) -> Result<(), String> {
        let state_dir =
            std::path::absolute(state_dir).map_err(|e| format!("{}: {e}", state_dir.display()))?;
        let Some(root) = state_dir.parent() else {
            return Ok(());
        };
        let service = win::account_sid(account)?;
        let installer = crate::windows_service::current_user_sid().map_err(|e| e.to_string())?;
        let trusted = [SID_SYSTEM, SID_ADMINISTRATORS, &service, &installer];
        win::enable_backup();
        no_link_in(&state_dir)?;
        let same = |a: &Path, b: &Path| a.as_os_str().eq_ignore_ascii_case(b.as_os_str());
        let ours = make(root)?
            || crate::cli::default_state_dir()
                .parent()
                .is_some_and(|own| same(own, root));
        // What others could read by what the folder inherited they still read.
        close_root(root, ours, &trusted, win::rights, || {
            let mut args = private_dir_args(root, account).split_off(1);
            args.extend(["/grant:r".into(), format!("*{SID_USERS}:(OI)(CI)RX")]);
            icacls(root, &args.iter().map(String::as_str).collect::<Vec<_>>())
        })?;
        look(
            &places(&root.join(SETTINGS_FILE), false)?,
            true,
            &trusted,
            win::rights,
        )?;
        close_folder(&crate::node_home::web_home(&state_dir), account, true)
    }

    /// Makes one folder private to the service, SYSTEM and the Administrators, who own it from then on, and
    /// reads back what it has. With `deep` all that is in it is looked at too: before the service ever ran.
    pub fn close_folder(folder: &Path, account: &str, deep: bool) -> Result<(), String> {
        let service = win::account_sid(account)?;
        let installer = crate::windows_service::current_user_sid().map_err(|e| e.to_string())?;
        win::enable_backup();
        no_link_in(folder)?;
        close_between(
            folder,
            deep,
            &[SID_SYSTEM, SID_ADMINISTRATORS, &service, &installer],
            win::rights,
            || {
                let made = make(folder)?;
                let args = private_dir_args(folder, account).split_off(1);
                icacls(folder, &args.iter().map(String::as_str).collect::<Vec<_>>())?;
                if made && ![SID_SYSTEM, &service].contains(&installer.as_str()) {
                    icacls(folder, &["/remove:g", &format!("*{installer}")])?;
                }
                icacls(folder, &["/setowner", &format!("*{SID_ADMINISTRATORS}")])
            },
        )?;
        let (protected, aces) = win::dacl(folder)?;
        dacl_is_private(protected, &aces, &service)
            .map_err(|why| format!("{}: not private: {why}", folder.display()))
    }
}
#[cfg(windows)]
pub use on_windows::{close, close_folder};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sidecar_run::{SID_ADMINISTRATORS, SID_SYSTEM};
    use std::cell::Cell;

    const SERVICE: &str = "S-1-5-80-1";
    const SOMEBODY: &str = "S-1-5-21-7";
    const USERS: &str = "S-1-5-32-545";
    const TRUSTED: [&str; 3] = [SID_SYSTEM, SID_ADMINISTRATORS, SERVICE];
    const MODIFY: u32 = 0x0013_01BF;
    const READ: u32 = 0x0012_00A9;

    fn access(owner: &str, aces: &[(&str, u32)]) -> Result<Access, String> {
        Ok(Access {
            owner: owner.into(),
            aces: aces
                .iter()
                .map(|(sid, mask)| (0, (*sid).into(), *mask))
                .collect(),
            file: (0, 0),
            content: None,
        })
    }

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("beside-state-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("web/.config/dreamference")).unwrap();
        std::fs::write(dir.join("web/.config/dreamference/config.toml"), "").unwrap();
        dir
    }

    #[test]
    fn a_folder_of_the_service_is_closed_only_when_all_in_it_is_the_nodes() {
        let dir = folder("owner");
        let web = dir.join("web");
        // Open to the users before it is closed, as what is new in `ProgramData` is.
        let run = |deep: bool, theirs: &str| {
            let closed = Cell::new(false);
            let rights = |place: &Path| {
                let owner = if place.ends_with(theirs) {
                    SOMEBODY
                } else {
                    SID_ADMINISTRATORS
                };
                access(
                    owner,
                    if closed.get() || place.is_file() {
                        &[(SERVICE, MODIFY), (USERS, READ)]
                    } else {
                        &[(USERS, MODIFY)]
                    },
                )
            };
            let done = close_between(&web, deep, &TRUSTED, rights, || {
                closed.set(true);
                Ok(())
            });
            (done, closed.get())
        };
        assert_eq!(run(true, "nobody's"), (Ok(()), true));
        for theirs in ["web", ".config", "dreamference", "config.toml"] {
            let (done, closed) = run(true, theirs);
            assert!(done.unwrap_err().contains(&format!(
                "{theirs}: it belongs to another account ({SOMEBODY})"
            )));
            assert!(!closed, "refused before anything was changed");
        }
        // Between two starts of a running node only the folder itself is looked at.
        assert!(run(false, "web").0.is_err() && run(false, "config.toml").0.is_ok());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_folder_of_the_service_that_others_change_after_it_is_closed_is_refused() {
        let dir = folder("after");
        let web = dir.join("web");
        let admits = |mask: u32| {
            close_between(
                &web,
                true,
                &TRUSTED,
                |_| access(SID_SYSTEM, &[(USERS, mask)]),
                || Ok(()),
            )
        };
        // A file that others may write is refused at the first look, a folder at the second.
        assert!(admits(MODIFY).unwrap_err().contains(USERS));
        assert_eq!(admits(READ), Ok(()));
        std::fs::remove_file(web.join(".config/dreamference/config.toml")).unwrap();
        assert!(admits(MODIFY).unwrap_err().contains(USERS));
        // One that somebody puts there between the looks is theirs.
        let late = web.join("late");
        let rights = |place: &Path| access(if place == late { SOMEBODY } else { SID_SYSTEM }, &[]);
        let put = || std::fs::write(&late, "").map_err(|e| e.to_string());
        assert!(
            close_between(&web, true, &TRUSTED, rights, put)
                .unwrap_err()
                .contains(SOMEBODY)
        );
        let gone = || std::fs::remove_dir_all(&web).map_err(|e| e.to_string());
        let own = |_: &Path| access(SID_SYSTEM, &[]);
        assert!(
            close_between(&web, true, &TRUSTED, own, gone)
                .unwrap_err()
                .contains("it is gone")
        );
        // What cannot be read is refused, not passed over.
        let unread = |_: &Path| Err("its access list cannot be read".to_string());
        assert!(close_between(&dir, true, &TRUSTED, unread, || Ok(())).is_err());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_in_place_of_a_folder_or_in_it_is_refused() {
        let dir = folder("link");
        let own = |_: &Path| access(SID_SYSTEM, &[]);
        let refused = |place: &Path, deep: bool| {
            let done = close_between(place, deep, &TRUSTED, own, || {
                panic!("closed what the link names")
            });
            assert!(
                done.unwrap_err().contains("it is a link"),
                "{}",
                place.display()
            );
        };
        std::os::unix::fs::symlink(dir.join("web"), dir.join("bridge")).unwrap();
        refused(&dir.join("bridge"), false);
        refused(&dir, true);
        std::fs::remove_file(dir.join("bridge")).unwrap();
        std::os::unix::fs::symlink(dir.join("gone"), dir.join("web/.config/link")).unwrap();
        refused(&dir.join("web"), true);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Elevated (a box proof): the real access lists, with the current user as the service's account.
    #[cfg(windows)]
    #[test]
    #[ignore = "needs an administrator: run by the box proof of `server install`"]
    fn on_windows_the_folders_beside_the_state_folder_are_closed_or_refused() {
        let run = |program: &str, args: &[&str]| {
            let out = std::process::Command::new(program)
                .args(args)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{program} {args:?}: {}",
                String::from_utf8_lossy(&out.stdout)
            );
        };
        let base = std::env::temp_dir().join(format!("beside-state-win-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (root, state) = (base.join("Ragon"), base.join("Ragon").join("node"));
        let me = std::env::var("USERNAME").unwrap();
        close(&state, &me).unwrap();
        close(&state, &me).unwrap();
        let web = root.join("web");
        assert!(web.is_dir(), "made with no sidecar installed");
        let named = |path: &Path| path.display().to_string();
        // Another owner, of the folder and of a file in it.
        let file = web.join("config.toml");
        std::fs::write(&file, "").unwrap();
        for place in [&file, &web] {
            run("icacls", &[&named(place), "/setowner", "*S-1-5-32-546"]);
            assert!(
                close(&state, &me).unwrap_err().contains("S-1-5-32-546"),
                "{}",
                place.display()
            );
            run("icacls", &[&named(place), "/setowner", "*S-1-5-32-544"]);
        }
        close(&state, &me).unwrap();
        // A junction in its place, and one in place of a sidecar's folder.
        std::fs::rename(&web, base.join("elsewhere")).unwrap();
        run(
            "cmd",
            &[
                "/c",
                "mklink",
                "/J",
                &named(&web),
                &named(&base.join("elsewhere")),
            ],
        );
        assert!(close(&state, &me).unwrap_err().contains("it is a link"));
        assert!(
            close_folder(&web, &me, false)
                .unwrap_err()
                .contains("it is a link")
        );
        std::fs::remove_dir(&web).unwrap();
        // The folder above admits others, and is not the one that the node makes for itself.
        run(
            "icacls",
            &[&named(&root), "/grant", "*S-1-5-32-545:(OI)(CI)M"],
        );
        assert!(close(&state, &me).unwrap_err().contains("--state-dir"));
        assert!(!web.exists(), "refused before anything was made");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn the_folder_above_is_closed_when_it_is_the_nodes_and_refused_when_it_is_not() {
        let dir = folder("root");
        let run = |ours: bool, owner: &str, mask: u32| {
            let closed = Cell::new(false);
            let rights =
                |_: &Path| access(owner, &[(USERS, if closed.get() { READ } else { mask })]);
            let done = close_root(&dir, ours, &TRUSTED, rights, || {
                closed.set(true);
                Ok(())
            });
            (done, closed.get())
        };
        assert_eq!(run(true, SID_SYSTEM, MODIFY), (Ok(()), true));
        assert_eq!(
            run(false, SID_SYSTEM, READ),
            (Ok(()), false),
            "closed already: left as it is"
        );
        let (done, closed) = run(false, SID_SYSTEM, MODIFY);
        assert!(
            done.unwrap_err().contains("--state-dir") && !closed,
            "other people's files may be in it"
        );
        for mask in [READ, MODIFY] {
            let (done, closed) = run(true, SOMEBODY, mask);
            assert!(done.unwrap_err().contains(SOMEBODY) && !closed);
        }
        assert!(
            close_root(
                &dir.join("not"),
                true,
                &TRUSTED,
                |_| access(SID_SYSTEM, &[]),
                || Ok(())
            )
            .is_err()
        );
        let _ = std::fs::remove_dir_all(dir);
    }
}
