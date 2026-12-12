use super::*;
use DependencyOperation::*;

fn args(operation: DependencyOperation, options: Value) -> Result<Vec<String>, String> {
    let mut options = options;
    options["directory"] = json!("/project");
    serde_json::from_value::<DependencyRequest>(options)
        .unwrap()
        .args(operation)
}

#[test]
fn accepts_options_for_each_command() {
    assert_eq!(args(Add,json!({"dependencies":["serde@1"],"kind":"dev","features":["derive"],"no_default_features":true,"optional":true,"package":"app","locked":true})).unwrap(),
    ["add","--package=app","--dev","--features=derive","--optional","--no-default-features","--locked"]);
    assert_eq!(
        args(
            Remove,
            json!({"dependencies":["serde"],"kind":"build","dry_run":true})
        )
        .unwrap(),
        ["remove", "--build", "--dry-run"]
    );
    assert_eq!(
        args(
            Update,
            json!({"dependencies":["serde"],"precise":"1.0.0","dry_run":true})
        )
        .unwrap(),
        ["update", "--package=serde", "--precise=1.0.0", "--dry-run"]
    );
    assert_eq!(
        args(Tree, json!({"invert":"serde"})).unwrap(),
        ["tree", "--depth=1", "--invert=serde"]
    );
    assert_eq!(
        args(Outdated, json!({})).unwrap(),
        ["outdated", "--root-deps-only"]
    );
}

#[test]
fn rejects_conflicting_options_and_flags_as_values() {
    for (operation, options) in [
        (Add, json!({})),
        (Remove, json!({})),
        (Add, json!({"dependencies":["a","b"],"path":"local"})),
        (Remove, json!({"dependencies":["--manifest-path"]})),
        (Tree, json!({"invert":"--help"})),
        (Update, json!({"precise":"1"})),
        (Outdated, json!({"offline":true})),
        (Outdated, json!({"package":"app"})),
        (Tree, json!({"dependencies":["app"]})),
        (Tree, json!({"kind":"dev"})),
        (Update, json!({"features":["a"]})),
        (Remove, json!({"dependencies":["a"],"depth":0})),
        (Tree, json!({"dry_run":true})),
    ] {
        assert!(args(operation, options).is_err());
    }
}
