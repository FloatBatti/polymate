use super::*;
use crate::skill_source::{SkillScope, SkillSource};

/// A fresh folder for one test.
fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("gs-claude-skills-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A skill in folder `name` under `root/skills`.
fn skill(root: &Path, name: &str) -> PathBuf {
    let file = skill_file(root, name);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "---\ndescription: x\n---\n").unwrap();
    file
}

/// The `sourceInfo` of `name` for a tab in `folder`, with no aliases and no
/// home folder.
fn find(name: &str, folder: &Path, config: &Path) -> Option<Value> {
    source_info(
        name,
        &[],
        &Place {
            folder,
            config,
            home: None,
        },
    )
}

fn source(info: Option<Value>) -> SkillSource {
    SkillSource::from_info(&info.expect("a source"), None)
}

#[test]
fn a_profile_skill_is_the_user_s_and_wins_over_a_project_one() {
    let dir = scratch("profile");
    let (config, repo) = (dir.join("profile"), dir.join("repo"));
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    let personal = skill(&config, "docs");
    skill(&repo.join(".claude"), "docs");
    let info = find("docs", &repo, &config);
    assert_eq!(
        info.as_ref().unwrap()["path"],
        personal.to_string_lossy().as_ref()
    );
    assert_eq!(
        source(info),
        SkillSource::Folder {
            dir: config.join("skills").display().to_string(),
            scope: Some(SkillScope::User),
        }
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_repository_skill_is_found_from_any_folder_inside_it_and_no_higher() {
    let dir = scratch("repo");
    let (config, repo) = (dir.join("profile"), dir.join("work").join("repo"));
    let inner = repo.join("crates").join("app");
    std::fs::create_dir_all(&inner).unwrap();
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    skill(&repo.join(".claude"), "review");
    // Above the repository's root: not this repository's.
    skill(&dir.join("work").join(".claude"), "outside");
    assert_eq!(
        source(find("review", &inner, &config)),
        SkillSource::Folder {
            dir: repo.join(".claude").join("skills").display().to_string(),
            scope: Some(SkillScope::Project),
        }
    );
    assert_eq!(find("outside", &inner, &config), None);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Claude Code lists a skill by its frontmatter `name` and gives its folder
/// as an alias: the folder is found through the alias.
#[test]
fn a_skill_named_apart_from_its_folder_is_found_through_its_alias() {
    let dir = scratch("alias");
    let (config, repo) = (dir.join("profile"), dir.join("repo"));
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    let file = skill(&repo.join(".claude"), "review-folder");
    let place = Place {
        folder: &repo,
        config: &config,
        home: None,
    };
    let info = source_info("review", &["review-folder".to_string()], &place);
    assert_eq!(info.unwrap()["path"], file.to_string_lossy().as_ref());
    assert_eq!(source_info("review", &[], &place), None);
    let _ = std::fs::remove_dir_all(&dir);
}

/// The nearest folder's skill wins over a farther one of the same name.
#[test]
fn the_nearest_project_skill_wins() {
    let dir = scratch("nearest");
    let (config, repo) = (dir.join("profile"), dir.join("repo"));
    let inner = repo.join("app");
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    skill(&repo.join(".claude"), "docs");
    let near = skill(&inner.join(".claude"), "docs");
    assert_eq!(
        find("docs", &inner, &config).unwrap()["path"],
        near.to_string_lossy().as_ref()
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// The walk, with the repository's root decided by the test: the real
/// folders above the temp folder may hold a `.git` of their own.
#[test]
fn the_walk_stops_at_the_repository_root_else_below_the_home_folder() {
    let folder = Path::new("/home/me/notes/today");
    let paths = |list: &[&str]| list.iter().map(PathBuf::from).collect::<Vec<_>>();
    let root = |at: &'static str| move |dir: &Path| dir == Path::new(at);
    assert_eq!(
        walk_up(folder, root("/home/me/notes"), Some(Path::new("/home/me"))),
        paths(&["/home/me/notes/today", "/home/me/notes"])
    );
    // Outside a repository: up to the home folder, which is left out.
    assert_eq!(
        walk_up(folder, |_| false, Some(Path::new("/home/me"))),
        paths(&["/home/me/notes/today", "/home/me/notes"])
    );
    // A tab at the home folder still looks there; with no home, up to the root.
    assert_eq!(
        walk_up(
            Path::new("/home/me"),
            |_| false,
            Some(Path::new("/home/me"))
        ),
        paths(&["/home/me"])
    );
    assert_eq!(
        walk_up(Path::new("/srv/app"), |_| false, None),
        paths(&["/srv/app", "/srv", "/"])
    );
}

#[test]
fn a_plugin_skill_names_its_plugin_and_applies_where_it_was_installed() {
    let dir = scratch("plugin");
    let (config, repo, other) = (dir.join("profile"), dir.join("repo"), dir.join("other"));
    for folder in [&repo, &other] {
        std::fs::create_dir_all(folder.join(".git")).unwrap();
    }
    let user = dir.join("cache").join("logo");
    let project = dir.join("cache").join("unity");
    skill(&user, "logo-design");
    skill(&project, "scenes");
    std::fs::create_dir_all(config.join("plugins")).unwrap();
    std::fs::write(
        config.join("plugins").join("installed_plugins.json"),
        json!({"version": 2, "plugins": {
            "logo@designs": [{"scope": "user", "installPath": user.to_string_lossy()}],
            "unity@games": [{"scope": "project", "installPath": project.to_string_lossy(),
                             "projectPath": repo.to_string_lossy()}],
            "empty@games": [{"scope": "project", "installPath": project.to_string_lossy(),
                             "projectPath": ""}],
        }})
        .to_string(),
    )
    .unwrap();
    assert_eq!(
        source(find("logo:logo-design", &other, &config)),
        SkillSource::Package {
            spec: "plugin:logo@designs".into(),
            scope: Some(SkillScope::User),
        }
    );
    assert_eq!(
        source(find("unity:scenes", &repo.join("src"), &config)),
        SkillSource::Package {
            spec: "plugin:unity@games".into(),
            scope: Some(SkillScope::Project),
        }
    );
    // Named apart from its folder: found through the alias.
    let place = Place {
        folder: &other,
        config: &config,
        home: None,
    };
    assert!(source_info("logo:fancy", &["logo:logo-design".into()], &place).is_some());
    // Installed for another project, for no project, or a command of the plugin.
    assert_eq!(find("unity:scenes", &other, &config), None);
    assert_eq!(find("empty:scenes", &other, &config), None);
    assert_eq!(find("logo:explain", &other, &config), None);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_project_path_matches_as_the_system_compares_paths() {
    let (folder, project) = (Path::new("/work/repo/src"), Path::new("/work/repo"));
    assert!(inside(folder, project));
    assert!(!inside(Path::new("/work/repo2"), project));
    assert!(!inside(folder, Path::new("")));
    if cfg!(windows) {
        assert!(inside(
            Path::new(r"C:\Work\Repo\src"),
            Path::new(r"c:\work\repo\")
        ));
        assert!(inside(
            Path::new(r"\\?\C:\Work\Repo"),
            Path::new(r"C:\work\repo")
        ));
        assert!(!inside(
            Path::new(r"C:\Work\Repo2"),
            Path::new(r"C:\Work\Repo")
        ));
    }
}

#[test]
fn commands_and_names_that_are_not_one_folder_get_no_source() {
    let dir = scratch("names");
    let config = dir.join("profile");
    skill(&config, "docs");
    for name in [
        "compact", "", ".", "..", "../docs", "a/b", "a\\b", ":docs", "x:",
    ] {
        assert_eq!(find(name, &dir, &config), None, "{name:?}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}
