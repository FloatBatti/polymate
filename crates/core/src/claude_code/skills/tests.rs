use super::*;
use crate::skill_source::{SkillScope, SkillSource};

/// A fresh folder for one test.
fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("gs-claude-skills-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A skill `name` under `root/skills`.
fn skill(root: &Path, name: &str) -> PathBuf {
    let file = skill_file(root, name);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, format!("---\nname: {name}\n---\n")).unwrap();
    file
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
    let info = source_info("docs", &repo, &config);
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
        source(source_info("review", &inner, &config)),
        SkillSource::Folder {
            dir: repo.join(".claude").join("skills").display().to_string(),
            scope: Some(SkillScope::Project),
        }
    );
    assert_eq!(source_info("outside", &inner, &config), None);
    let _ = std::fs::remove_dir_all(&dir);
}

/// The walk itself, with the repository's root decided by the test: the
/// real folders above the temp folder may hold a `.git` of their own.
#[test]
fn the_walk_stops_at_the_repository_root_or_stays_in_the_folder() {
    let folder = Path::new("/work/repo/crates/app");
    let root = |at: &'static str| move |dir: &Path| dir == Path::new(at);
    assert_eq!(
        walk_to_root(folder, root("/work/repo")),
        ["/work/repo/crates/app", "/work/repo/crates", "/work/repo"]
            .map(PathBuf::from)
            .to_vec()
    );
    assert_eq!(walk_to_root(folder, |_| false), vec![folder.to_path_buf()]);
}

/// A skill in the tab's own folder is found with no repository around it,
/// whatever lies above the temp folder.
#[test]
fn outside_a_repository_the_folder_s_own_skills_are_found() {
    let dir = scratch("plain");
    let (config, folder) = (dir.join("profile"), dir.join("notes").join("today"));
    std::fs::create_dir_all(&folder).unwrap();
    skill(&folder.join(".claude"), "here");
    assert!(source_info("here", &folder, &config).is_some());
    let _ = std::fs::remove_dir_all(&dir);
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
        }})
        .to_string(),
    )
    .unwrap();
    assert_eq!(
        source(source_info("logo:logo-design", &other, &config)),
        SkillSource::Package {
            spec: "plugin:logo@designs".into(),
            scope: Some(SkillScope::User),
        }
    );
    assert_eq!(
        source(source_info("unity:scenes", &repo.join("src"), &config)),
        SkillSource::Package {
            spec: "plugin:unity@games".into(),
            scope: Some(SkillScope::Project),
        }
    );
    // Installed for another project, or a command of the plugin.
    assert_eq!(source_info("unity:scenes", &other, &config), None);
    assert_eq!(source_info("logo:explain", &other, &config), None);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn commands_and_names_that_are_not_one_folder_get_no_source() {
    let dir = scratch("names");
    let config = dir.join("profile");
    skill(&config, "docs");
    for name in [
        "compact", "", ".", "..", "../docs", "a/b", "a\\b", ":docs", "x:",
    ] {
        assert_eq!(source_info(name, &dir, &config), None, "{name:?}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}
