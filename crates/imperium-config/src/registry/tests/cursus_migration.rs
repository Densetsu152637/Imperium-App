//! The one-time move of settings written under the names Cursus had before. The old names come
//! from [`imperium_policy::old_runtime`].

use imperium_policy::old_runtime;

use super::*;

fn write_user(paths: &Paths, text: &str) {
    std::fs::create_dir_all(paths.config_dir()).unwrap();
    std::fs::write(paths.user_config_file(), text).unwrap();
}

fn user_text(paths: &Paths) -> String {
    std::fs::read_to_string(paths.user_config_file()).unwrap()
}

fn settings(paths: &Paths) -> crate::Settings {
    load(paths, None, []).unwrap().settings().unwrap()
}

#[test]
fn the_first_start_moves_every_earlier_key_and_spec_and_the_second_changes_nothing() {
    let (name, prefix) = (old_runtime::NAME, old_runtime::PREFIX);
    let custom = if cfg!(windows) {
        "C:/build/ncm-server.exe"
    } else {
        "/build/ncm-server"
    };
    let (_home, paths) = home();
    write_user(
        &paths,
        &format!(
            r#"# mine
[models]
default = "{prefix}princeps" # the default
hidden = ["{prefix}old", "llamacpp:q"]
disabled = ["{prefix}off"]

[[models.catalog]]
id = "p"
spec = "{prefix}princeps"
location = "local"
tier = "basic"

[models.overrides."{prefix}row"]
alias = "kept"

[routing]
knowledge_model = "{prefix}princeps"

[[routing.rules]]
when_tag = "docs"
use = ["p"]

# the runtime
[runtime.{name}]
custom_path = '{custom}' # my build
device = "cpu"
context = 4096
extra_args = ["--prefill-chunk", "512"]
update = "off"

[runtime.llamacpp]
idle_unload_s = 60
"#
        ),
    );
    assert!(migrate_runtime_name(&paths, []).unwrap());
    let written = user_text(&paths);
    assert!(!written.contains(prefix), "{written}");
    assert!(!written.contains(old_runtime::TABLE), "{written}");
    for kept in [
        "# mine",
        "# the default",
        "# the runtime",
        "# my build",
        "[runtime.cursus]",
        "idle_unload_s = 60",
        "\"llamacpp:q\"",
        "cursus:row",
        "alias = \"kept\"",
    ] {
        assert!(written.contains(kept), "{kept} is missing:\n{written}");
    }
    let settings = settings(&paths);
    let cursus = &settings.runtime.cursus;
    assert_eq!(cursus.custom_path.as_deref(), Some(Path::new(custom)));
    assert_eq!(cursus.device, "cpu");
    assert_eq!(cursus.context, crate::ContextLimit::Tokens(4096));
    assert_eq!(cursus.extra_args, ["--prefill-chunk", "512"]);
    assert_eq!(cursus.update, "off");
    assert_eq!(settings.models.default.as_deref(), Some("cursus:princeps"));
    assert_eq!(settings.models.hidden, ["cursus:old", "llamacpp:q"]);
    assert_eq!(settings.models.disabled, ["cursus:off"]);
    assert_eq!(settings.models.catalog[0].spec, "cursus:princeps");
    assert_eq!(settings.routing.knowledge_model, "cursus:princeps");

    assert!(!migrate_runtime_name(&paths, []).unwrap());
    assert_eq!(
        user_text(&paths),
        written,
        "the second start changes nothing"
    );
}

#[test]
fn a_key_set_under_both_names_keeps_the_new_value() {
    let name = old_runtime::NAME;
    for text in [
        format!(
            "[runtime.{name}]\ndevice = \"cpu\"\nupdate = \"off\" # keep me\n\
             [runtime.cursus]\ndevice = \"cuda\"\n"
        ),
        format!(
            "runtime = {{ {name} = {{ device = \"cpu\", update = \"off\" }}, \
             cursus = {{ device = \"cuda\" }} }}\n"
        ),
    ] {
        let (_home, paths) = home();
        write_user(&paths, &text);
        assert!(migrate_runtime_name(&paths, []).unwrap());
        let written = user_text(&paths);
        assert!(!written.contains(name), "{written}");
        assert!(!written.contains("\"cpu\""), "{written}");
        let cursus = settings(&paths).runtime.cursus;
        assert_eq!(
            (cursus.device.as_str(), cursus.update.as_str()),
            ("cuda", "off")
        );
    }
}

#[test]
fn a_file_with_nothing_old_or_no_file_is_left_alone() {
    let (_home, paths) = home();
    assert!(!migrate_runtime_name(&paths, []).unwrap());
    assert!(!paths.user_config_file().exists());
    let text = "[runtime.cursus]\ndevice   =   \"cpu\"\n";
    write_user(&paths, text);
    assert!(!migrate_runtime_name(&paths, []).unwrap());
    assert_eq!(user_text(&paths), text);
}

#[test]
fn a_read_only_or_invalid_file_is_left_as_it_was_and_the_old_keys_are_still_read() {
    let table = old_runtime::TABLE;
    let text = format!("[{table}]\ndevice = \"cpu\"\n");
    let (_home, paths) = home();
    write_user(&paths, &text);
    let file = paths.user_config_file();
    let writable = std::fs::metadata(&file).unwrap().permissions();
    let mut read_only = writable.clone();
    read_only.set_readonly(true);
    std::fs::set_permissions(&file, read_only).unwrap();
    let refused = migrate_runtime_name(&paths, []);
    let after = user_text(&paths);
    let read = settings(&paths);
    std::fs::set_permissions(&file, writable).unwrap();
    assert!(refused.is_err(), "{refused:?}");
    assert_eq!(after, text);
    assert_eq!(read.runtime.cursus.device, "cpu");

    // Would not load after the move, and not TOML at all.
    for text in [
        format!("[{table}]\ndevice = \"rocm\"\n"),
        format!("[{table}]\ndevice = \n"),
    ] {
        let (_home, paths) = home();
        write_user(&paths, &text);
        assert!(migrate_runtime_name(&paths, []).is_err(), "{text}");
        assert_eq!(user_text(&paths), text);
    }
}

#[test]
fn an_environment_variable_under_the_earlier_name_is_still_read() {
    let (_home, paths) = home();
    let variable = format!(
        "IMPERIUM_RUNTIME__{}__DEVICE",
        old_runtime::NAME.to_ascii_uppercase()
    );
    let read = load(&paths, None, owned(&[(variable.as_str(), "cpu")]))
        .unwrap()
        .settings()
        .unwrap();
    assert_eq!(read.runtime.cursus.device, "cpu");
}
