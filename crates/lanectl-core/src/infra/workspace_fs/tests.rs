//! Directories made in a temporary directory.

use std::collections::BTreeMap;

use super::*;
use crate::domain::ids::ResourceClass;
use crate::domain::recipe::Recipe;

fn recipe(name: &str, detect: &[&str]) -> Recipe {
    Recipe::new(
        RecipeName::new(name).unwrap(),
        detect.iter().map(|pattern| (*pattern).to_owned()).collect(),
        ResourceClass::new("build").unwrap(),
        BTreeMap::new(),
    )
}

fn recipes() -> Recipes {
    Recipes::new([
        recipe("cargo", &["Cargo.toml"]),
        recipe("dotnet", &["*.csproj", "*.sln"]),
        recipe("node", &["package.json"]),
    ])
}

fn names(located: &Located) -> Vec<&str> {
    located.detected.iter().map(RecipeName::as_str).collect()
}

#[test]
fn a_star_matches_any_run_of_characters() {
    assert!(matches("Cargo.toml", "Cargo.toml"));
    assert!(!matches("Cargo.toml", "cargo.toml"));
    assert!(matches("*.csproj", "App.csproj"));
    assert!(matches("*.csproj", ".csproj"));
    assert!(!matches("*.csproj", "App.csproj.bak"));
    assert!(matches("build.gradle*", "build.gradle.kts"));
    assert!(matches("a*b*c", "a-b-b-c"));
    assert!(!matches("a*b*c", "a-c"));
    assert!(!matches("ab*ba", "aba"));
}

#[tokio::test]
async fn spellings_of_one_directory_give_one_key() {
    let root = tempfile::tempdir().unwrap();
    let real = root.path().join("real");
    tokio::fs::create_dir(&real).await.unwrap();
    let link = root.path().join("link");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let canonical = tokio::fs::canonicalize(&real).await.unwrap();
    let dotted = root.path().join(".").join("real").join("..").join("real");
    let none = Recipes::new([]);
    for spelling in [&real, &link, &dotted] {
        let located = FsWorkspaces.locate(Some(spelling), &none).await.unwrap();
        assert_eq!(
            located.key.as_str(),
            canonical.to_str().unwrap(),
            "{spelling:?}"
        );
        assert_eq!(located.location.as_path(), canonical);
    }
}

#[tokio::test]
async fn no_directory_means_the_current_one() {
    let located = FsWorkspaces.locate(None, &Recipes::new([])).await.unwrap();
    let current = tokio::fs::canonicalize(".").await.unwrap();
    assert_eq!(located.location.as_path(), current);
}

#[tokio::test]
async fn a_missing_directory_or_a_file_is_not_a_workspace() {
    let root = tempfile::tempdir().unwrap();
    let missing = root.path().join("missing");
    let result = FsWorkspaces.locate(Some(&missing), &recipes()).await;
    assert!(
        matches!(result, Err(WorkspaceError::Locate(_))),
        "{result:?}"
    );
    let file = root.path().join("file");
    tokio::fs::write(&file, "").await.unwrap();
    let result = FsWorkspaces.locate(Some(&file), &recipes()).await;
    assert!(
        matches!(result, Err(WorkspaceError::Locate(_))),
        "{result:?}"
    );
}

#[tokio::test]
async fn recipes_whose_markers_are_at_the_top_are_detected() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    tokio::fs::write(dir.join("Cargo.toml"), "").await.unwrap();
    tokio::fs::write(dir.join("App.csproj"), "").await.unwrap();
    tokio::fs::create_dir(dir.join("package.json"))
        .await
        .unwrap();
    tokio::fs::create_dir(dir.join("sub")).await.unwrap();
    tokio::fs::write(dir.join("sub").join("x.sln"), "")
        .await
        .unwrap();
    let located = FsWorkspaces.locate(Some(dir), &recipes()).await.unwrap();
    assert_eq!(names(&located), ["cargo", "dotnet"]);

    let empty = tempfile::tempdir().unwrap();
    let located = FsWorkspaces
        .locate(Some(empty.path()), &recipes())
        .await
        .unwrap();
    assert!(located.detected.is_empty());
}
