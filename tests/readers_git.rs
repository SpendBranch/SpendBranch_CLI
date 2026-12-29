//! The repository resolver: git without a shell, with a timeout, never outside a project.
use spendbranch::readers::git::RepoResolver;
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

fn git_exists() -> bool {
    Command::new("git").arg("--version").output().is_ok()
}

fn repo(dir: &Path, origin: Option<&str>) {
    fs::create_dir_all(dir).unwrap();
    let git = |args: &[&str]| {
        assert!(
            Command::new("git")
                .args(args)
                .current_dir(dir)
                .output()
                .unwrap()
                .status
                .success()
        )
    };
    git(&["init", "-q"]);
    if let Some(url) = origin {
        git(&["remote", "add", "origin", url]);
    }
}

#[test]
fn it_reads_origin_and_remembers_the_answer() {
    if !git_exists() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().join("work/portal");
    repo(&project, Some("git@github.com:Acme/Portal.git"));
    let mut r = RepoResolver::new(Some(tmp.path().join("home")));
    let cwd = project.to_string_lossy().into_owned();
    assert_eq!(r.resolve(&cwd).as_deref(), Some("github.com/acme/portal"));
    fs::remove_dir_all(&project).unwrap();
    assert_eq!(
        r.resolve(&cwd).as_deref(),
        Some("github.com/acme/portal"),
        "cached: git is not asked twice"
    );
}

#[cfg(unix)]
#[test]
fn a_name_of_the_ssh_configuration_becomes_the_server_it_stands_for() {
    if !git_exists() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let ssh = tmp.path().join("fake-ssh");
    crate::uploads::fake_ssh(&ssh);
    let mut r = RepoResolver::new(None).with_ssh(ssh.clone().into());
    for (n, (origin, key)) in [
        ("git@work:Acme/Portal.git", "github.com/acme/portal"),
        ("git@github.com-work:acme/api.git", "github.com/acme/api"),
        ("ssh://git@work/acme/web.git", "github.com/acme/web"),
        // The configuration may depend on who signs in.
        ("deploy@work:acme/web.git", "git.corp.example/acme/web"),
        ("ssh://deploy:pw@work/acme/api", "git.corp.example/acme/api"),
        ("ssh://work/acme/api.git", "github.com/acme/api"),
        ("git@corp:acme/api.git", "git.corp.example/acme/api"),
        // One that leads to a provider is that provider's, whatever it looks like.
        ("git@git.example.com:acme/api.git", "github.com/acme/api"),
        // A real name stays: other people's computers know it by that one.
        (
            "git@gitlab.example.com:acme/api.git",
            "gitlab.example.com/acme/api",
        ),
        ("git@git_work:acme/api.git", "github.com/acme/api"),
        // A port of its own: another name of the same host may be another server.
        ("git@odd:acme/api.git", "odd/acme/api"),
        ("git@box:acme/api.git", "box/acme/api"),
        ("git@slow:acme/api.git", "slow/acme/api"),
        ("git@unknown:acme/api.git", "unknown/acme/api"),
        // Nothing to ask: a provider, not SSH, or not a host name.
        ("git@github.com:acme/api.git", "github.com/acme/api"),
        ("https://corp/acme/api.git", "corp/acme/api"),
        ("git@-oProxyCommand=x:acme/api.git", ""),
    ]
    .into_iter()
    .enumerate()
    {
        let dir = tmp.path().join(format!("p{n}"));
        repo(&dir, Some(origin));
        let found = r.resolve(&dir.to_string_lossy());
        assert_eq!(found.as_deref().unwrap_or(""), key, "{origin}");
    }
    let asked = fs::read_to_string(tmp.path().join("fake-ssh.asked")).unwrap();
    let asked: Vec<_> = asked.lines().collect();
    assert_eq!(
        asked,
        [
            "git@work",
            "git@github.com-work",
            "deploy@work",
            "work",
            "git@corp",
            "git@git.example.com",
            "git@gitlab.example.com",
            "git@git_work",
            "git@odd",
            "git@box",
            "git@slow",
            "git@unknown"
        ],
        "each host once for each user"
    );
}

#[cfg(unix)]
#[test]
fn an_ssh_that_takes_too_long_never_replaces_the_repository_already_known() {
    use spendbranch::readers::git::folder_hash;
    if !git_exists() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let ssh = tmp.path().join("fake-ssh");
    crate::uploads::fake_ssh(&ssh);
    let project = tmp.path().join("p");
    repo(&project, Some("git@slow:acme/api.git"));
    let cwd = project.to_string_lossy().into_owned();
    let known = [(folder_hash(&cwd), "github.com/acme/api".to_owned())];
    let mut r = RepoResolver::new(None)
        .knowing(known.into())
        .with_ssh(ssh.into());
    assert_eq!(r.resolve(&cwd).as_deref(), Some("github.com/acme/api"));
    assert!(r.found.is_empty(), "the name is not remembered");
}

#[test]
fn a_computer_without_ssh_keeps_the_name_in_the_remote() {
    if !git_exists() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    repo(tmp.path(), Some("git@work:acme/portal.git"));
    let mut r = RepoResolver::new(None).with_ssh("definitely-not-a-program-xyz".into());
    let found = r.resolve(&tmp.path().to_string_lossy());
    assert_eq!(found.as_deref(), Some("work/acme/portal"));
}

#[test]
fn a_folder_without_origin_or_without_git_has_no_repository() {
    if !git_exists() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    repo(&tmp.path().join("no-origin"), None);
    fs::create_dir_all(tmp.path().join("plain")).unwrap();
    let mut r = RepoResolver::new(None);
    for dir in ["no-origin", "plain", "does-not-exist"] {
        assert_eq!(
            r.resolve(&tmp.path().join(dir).to_string_lossy()),
            None,
            "{dir}"
        );
    }
}

#[test]
fn the_home_folder_a_filesystem_root_and_relative_paths_are_never_projects() {
    if !git_exists() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    repo(&home, Some("https://github.com/acme/dotfiles.git")); // a repo, but it is the home folder
    let root: PathBuf = tmp.path().ancestors().last().unwrap().to_path_buf();
    let mut r = RepoResolver::new(Some(home.clone()));
    assert_eq!(r.resolve(&home.to_string_lossy()), None);
    assert_eq!(r.resolve(&root.to_string_lossy()), None);
    assert_eq!(r.resolve("some/relative/dir"), None);
    assert_eq!(r.resolve(""), None);
}

#[test]
fn a_missing_git_is_just_no_repository() {
    let tmp = tempfile::tempdir().unwrap();
    let mut r = RepoResolver::with_program(
        "definitely-not-a-program-xyz".into(),
        None,
        Duration::from_secs(1),
    );
    assert_eq!(r.resolve(&tmp.path().to_string_lossy()), None);
}

#[cfg(unix)]
#[test]
fn a_git_that_hangs_is_stopped_after_the_timeout() {
    use std::{os::unix::fs::PermissionsExt, time::Instant};
    let tmp = tempfile::tempdir().unwrap();
    let fake = tmp.path().join("slow-git");
    fs::write(&fake, "#!/bin/sh\nsleep 10\n").unwrap();
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).unwrap();
    let mut r = RepoResolver::with_program(fake.into(), None, Duration::from_millis(300));
    let started = Instant::now();
    assert_eq!(r.resolve(&tmp.path().to_string_lossy()), None);
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "took {:?}",
        started.elapsed()
    );
}

/// Starting a program takes tens of milliseconds on Windows: one folder after the other, the
/// first sync of someone with hundreds of projects would wait half a minute for git.
#[cfg(unix)]
#[test]
fn many_folders_are_asked_about_at_the_same_time_and_each_keeps_its_answer() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let asked = tmp.path().join("asked");
    fs::create_dir_all(&asked).unwrap();
    let git = tmp.path().join("git");
    // It only answers while another folder is being asked about too.
    fs::write(
        &git,
        format!(
            "#!/bin/sh\n[ $1 = --exec-path ] && exit 1\nname=$(basename \"$2\")\n: > '{dir}'/$name\n\
             while [ $(ls '{dir}' | wc -l) -lt 2 ]; do sleep 0.01; done\n\
             [ $name = p3 ] && exit 2\necho https://github.com/acme/$name.git\n",
            dir = asked.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&git, fs::Permissions::from_mode(0o755)).unwrap();
    let folders: Vec<String> = (0..20)
        .map(|n| {
            let dir = tmp.path().join(format!("work/p{n}"));
            fs::create_dir_all(&dir).unwrap();
            dir.to_string_lossy().into_owned()
        })
        .collect();
    let mut r = RepoResolver::with_program(git.into(), None, Duration::from_secs(5));
    r.resolve_all(folders.iter().chain(&folders).map(String::as_str));
    fs::remove_file(tmp.path().join("git")).unwrap();
    for (n, folder) in folders.iter().enumerate() {
        let expected = (n != 3).then(|| format!("github.com/acme/p{n}"));
        assert_eq!(r.resolve(folder), expected, "p{n}");
    }
    let found: Vec<_> = r.found.iter().map(|(hash, _)| *hash).collect();
    let in_order: Vec<_> = folders
        .iter()
        .map(|f| spendbranch::readers::git::folder_hash(f))
        .collect();
    assert_eq!(
        found, in_order,
        "each folder once, in the order they were met"
    );
}

/// The `git` of the PATH may only start the real one (Git for Windows, macOS): two programs for
/// each folder. With many folders, the real one is asked directly.
#[cfg(unix)]
#[test]
fn many_folders_are_asked_about_without_the_launcher_of_git() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let script = |path: &Path, text: String| {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    };
    let folders: Vec<String> = (0..20)
        .map(|n| {
            let dir = tmp.path().join(format!("work/p{n}"));
            fs::create_dir_all(&dir).unwrap();
            dir.to_string_lossy().into_owned()
        })
        .collect();
    // The real one says the same about itself, or it is not the one behind the launcher.
    for (kind, says, by_launcher) in [("same", "same", 1), ("other", "elsewhere", 21)] {
        let home = tmp.path().join(kind);
        let (launcher, asked) = (home.join("cmd/git"), home.join("asked"));
        let core = |name: &str| tmp.path().join(name).join("libexec/git-core");
        let text = |name: &str, says: PathBuf| {
            format!(
                "#!/bin/sh\necho {name} >> '{}'\n[ $1 = --exec-path ] && echo '{}' && exit\n\
                 echo https://github.com/acme/$(basename \"$2\").git\n",
                asked.display(),
                says.display()
            )
        };
        script(&launcher, text("launcher", core(kind)));
        script(&home.join("bin/git"), text("real", core(says)));
        let mut r = RepoResolver::with_program(launcher.into(), None, Duration::from_secs(5));
        r.resolve_all(folders.iter().map(String::as_str));
        for (n, folder) in folders.iter().enumerate() {
            assert_eq!(r.resolve(folder), Some(format!("github.com/acme/p{n}")));
        }
        let asked = fs::read_to_string(asked).unwrap();
        let launched = asked.lines().filter(|l| *l == "launcher").count();
        assert_eq!(launched, by_launcher, "{kind}");
    }
}

#[cfg(unix)]
#[test]
fn a_git_that_was_slow_once_is_asked_again_a_few_times_in_a_run() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let fake = tmp.path().join("busy-git");
    let asked = tmp.path().join("asked");
    let script = format!(
        "#!/bin/sh\necho x >> '{}'\nif [ -e \"$2/busy\" ]; then rm \"$2/busy\"; exec sleep 10; fi\necho https://github.com/acme/portal\n",
        asked.display()
    );
    fs::write(&fake, script).unwrap();
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).unwrap();
    let mut r =
        RepoResolver::with_program(fake.into(), None, Duration::from_millis(400)).asking_again();
    let answers: Vec<_> = (0..4)
        .map(|n| {
            let dir = tmp.path().join(format!("p{n}"));
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("busy"), "").unwrap();
            r.resolve(&dir.to_string_lossy())
        })
        .collect();
    let found = Some("github.com/acme/portal".to_owned());
    assert_eq!(answers, [found.clone(), found.clone(), found, None]);
    assert_eq!(fs::read_to_string(asked).unwrap().lines().count(), 7);
}

#[cfg(unix)]
#[test]
fn the_folder_name_is_never_interpreted_by_a_shell() {
    if !git_exists() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let nasty = tmp
        .path()
        .join("repo $(touch pwned); `touch pwned2` && touch pwned3");
    repo(&nasty, Some("https://github.com/acme/portal.git"));
    let mut r = RepoResolver::new(None);
    assert_eq!(
        r.resolve(&nasty.to_string_lossy()).as_deref(),
        Some("github.com/acme/portal")
    );
    for marker in ["pwned", "pwned2", "pwned3"] {
        assert!(
            !nasty.join(marker).exists() && !tmp.path().join(marker).exists(),
            "{marker} was created"
        );
    }
}

#[test]
fn network_shares_are_recognized_in_every_spelling() {
    use spendbranch::readers::git::is_network_path;
    for share in [
        r"\\server\share\repo",
        "//server/share/repo",
        r"\\?\UNC\server\share",
        r"\\.\UNC\server\share",
        r"\\server",
        // case and device spellings Windows reads as the same share
        r"\\?\unc\server\share",
        r"\\.\unc\server\share",
        "//?/Unc/server/share/repo",
        r"\\?\GLOBALROOT\Device\Mup\server\share",
        r"\\.\pipe\name",
        r"\\?\",
        r"\\?\C",
        // NT paths Win32 passes through, and a drive that climbs out with `..`
        r"\??\UNC\server\share",
        "/??/UNC/server/share",
        r"\\.\C:\..\UNC\server\share",
        r"\\?\C:\work\..\..\UNC\server",
    ] {
        assert!(is_network_path(share), "{share}");
    }
    for local in [
        r"C:\work\repo",
        "C:/work/repo",
        r"\\?\C:\work\repo",
        r"\\.\C:\work",
        r"\\?\d:\work",
        "//?/C:/work",
        r"\\?\C:",
        "/home/dev/repo",
        "relative/dir",
        "",
    ] {
        assert!(!is_network_path(local), "{local}");
    }
}

#[test]
fn a_network_path_never_reaches_git() {
    let tmp = tempfile::tempdir().unwrap();
    let marker = tmp.path().join("git-was-run");
    // A "git" that records being run: it must not be, for a path that points at another machine.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let fake = tmp.path().join("fake-git");
        fs::write(
            &fake,
            format!(
                "#!/bin/sh\ntouch '{}'\necho https://github.com/a/b\n",
                marker.display()
            ),
        )
        .unwrap();
        fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).unwrap();
        let mut r = RepoResolver::with_program(fake.into(), None, Duration::from_secs(2));
        assert_eq!(r.resolve("//server/share/repo"), None);
        assert!(!marker.exists(), "git was started for a network path");
    }
    let _ = marker;
}

#[test]
fn git_is_run_with_a_clean_environment_and_exact_arguments() {
    let r = RepoResolver::new(None);
    let cmd = r.build_command("/work/portal");
    assert_eq!(cmd.get_program(), "git");
    let args: Vec<_> = cmd
        .get_args()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        args,
        ["-C", "/work/portal", "remote", "get-url", "origin"],
        "no shell, no extra options"
    );
    let envs: std::collections::HashMap<_, _> = cmd
        .get_envs()
        .map(|(k, v)| {
            (
                k.to_string_lossy().into_owned(),
                v.map(|v| v.to_string_lossy().into_owned()),
            )
        })
        .collect();
    assert_eq!(envs["GIT_TERMINAL_PROMPT"].as_deref(), Some("0"));
    for var in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_COMMON_DIR",
    ] {
        assert_eq!(
            envs.get(var),
            Some(&None),
            "{var} must be removed, not inherited"
        );
    }
}
