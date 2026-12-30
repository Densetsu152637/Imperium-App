//! A pet package's WebAssembly behaviour: what is refused before anything is compiled, what a
//! tick is told and answers, and that a behaviour stays stopped.

use std::path::Path;

use imperium_pets::behaviour::Input;
use imperium_pets::{Behaviour, Pet};

const IDLE: Input<'static> = Input {
    dt_ms: 1_000,
    animation: "idle",
    free: true,
    quiet_ms: 0,
};

/// A module of `items` with one page of exported memory and a `tick` that runs `body`.
fn with(items: &str, body: &str) -> String {
    format!(r#"(module {items} (memory (export "memory") 1 1) (func (export "tick") {body}))"#)
}

fn load(wat: &str) -> Result<Behaviour, String> {
    Behaviour::load(&wat::parse_str(wat).unwrap(), 7)
}

/// Asserts that `wat` is refused for `reason`, which only the check before compilation words.
fn refused(wat: &str, reason: &str) {
    match load(wat) {
        Ok(_) => panic!("accepted: {wat}"),
        Err(error) => assert!(error.contains(reason), "{error:?} for {wat}"),
    }
}

/// Stores `value` in output word 16.
fn ask(value: &str) -> String {
    format!("(i32.store (i32.const 64) {value})")
}

#[test]
fn a_module_within_the_limits_loads() {
    let globals = "(global i32 (i32.const 0))".repeat(32);
    let functions = "(func)".repeat(63);
    let locals = "(local i32)".repeat(64);
    load(&with(&format!("{globals} {functions}"), &locals)).unwrap();
    load(r#"(module (memory (export "memory") 2 2) (func (export "tick")))"#).unwrap();
}

#[test]
fn a_module_over_the_size_or_memory_limits_is_refused() {
    let data = format!(r#"(data (i32.const 0) "{}")"#, "a".repeat(4_100));
    refused(&with(&data, ""), "at most 4096 bytes");
    let memory = |limits: &str| {
        format!(r#"(module (memory (export "memory") {limits}) (func (export "tick")))"#)
    };
    refused(&memory("3 3"), "at most 2 pages");
    refused(&memory("1 3"), "at most 2 pages");
    refused(&memory("1"), "at most 2 pages");
    refused(&memory("0 1"), "too small");
}

#[test]
fn a_module_with_another_import_or_a_missing_export_is_refused() {
    for import in [
        r#"(import "env" "rand" (func (result i32)))"#,
        r#"(import "imperium" "read" (func (result i32)))"#,
        r#"(import "imperium" "rand" (func (param i32) (result i32)))"#,
        r#"(import "imperium" "rand" (memory 1 1))"#,
        r#"(import "imperium" "rand" (func (result i32)))
           (import "imperium" "rand" (func (result i32)))"#,
    ] {
        refused(
            &with(import, ""),
            "the only import allowed is imperium.rand",
        );
    }
    refused(
        r#"(module (memory 1 1) (func (export "tick")))"#,
        "must export its memory",
    );
    refused(
        r#"(module (memory (export "memory") 1 1) (func))"#,
        "must export a function \"tick\"",
    );
    refused(
        r#"(module (memory (export "memory") 1 1) (func (export "tick") (param i32)))"#,
        "takes and returns nothing",
    );
}

#[test]
fn a_start_function_or_a_table_or_too_many_globals_locals_or_functions_are_refused() {
    refused(
        &with("(func $spin (loop br 0)) (start $spin)", ""),
        "a start function is not allowed",
    );
    refused(&with("(table 1 funcref)", ""), "tables are not allowed");
    refused(
        &with("(table 1000000 funcref)", ""),
        "tables are not allowed",
    );
    refused(
        &with("(func $f) (elem declare func $f)", ""),
        "element segments are not allowed",
    );
    let globals = "(global i32 (i32.const 0))".repeat(33);
    refused(&with(&globals, ""), "at most 32 globals");
    refused(&with("", &"(local i32)".repeat(65)), "more than 64 locals");
    refused(&with(&"(func)".repeat(64), ""), "at most 64 functions");
}

#[test]
fn instructions_beyond_the_behaviours_of_mods_are_refused_except_loops() {
    for body in [
        "(drop (memory.grow (i32.const 1)))",
        "(drop (i64.const 1))",
        "(drop (f32.const 1))",
        "(memory.fill (i32.const 0) (i32.const 0) (i32.const 8))",
    ] {
        refused(&with("", body), "instruction not allowed");
    }
    refused(&with("(func $f (call $f))", ""), "recursion is not allowed");
    load(&with(
        "",
        "(local i32) (loop $l (local.set 0 (i32.add (local.get 0) (i32.const 1)))
           (br_if $l (i32.lt_u (local.get 0) (i32.const 100))))",
    ))
    .unwrap();
}

#[test]
fn a_tick_reads_the_input_words_and_its_shot_is_returned() {
    // Asks for `celebrating` (3) when every input word is as expected.
    let word = |index: u32, value: i32| {
        format!(
            "(i32.eq (i32.load (i32.const {})) (i32.const {value}))",
            index * 4
        )
    };
    let all = [
        word(0, 1),
        word(1, 1_000),
        word(2, 0),
        word(3, 7),
        word(4, 2),
        word(5, 1234),
        word(6, 0),
        word(11, 0),
    ]
    .into_iter()
    .reduce(|a, b| format!("(i32.and {a} {b})"))
    .unwrap();
    let body = ask(&format!("(i32.mul (i32.const 3) {all})"));
    let mut behaviour = load(&with("", &body)).unwrap();
    let input = Input {
        dt_ms: 5_000,
        animation: "working",
        free: false,
        quiet_ms: 1234,
    };
    assert_eq!(behaviour.tick(&input), Ok(Some("celebrating")));
    // The tick count moved on.
    assert_eq!(behaviour.tick(&input), Ok(None));
}

#[test]
fn the_host_clears_the_output_before_every_tick() {
    let body = format!(
        "(if (i32.eqz (global.get 0)) (then {} (global.set 0 (i32.const 1))))",
        ask("(i32.const 2)")
    );
    let mut behaviour = load(&with("(global (mut i32) (i32.const 0))", &body)).unwrap();
    assert_eq!(behaviour.tick(&IDLE), Ok(Some("jumping")));
    assert_eq!(behaviour.tick(&IDLE), Ok(None));
}

#[test]
fn rand_is_seeded() {
    let wat = wat::parse_str(with(
        r#"(import "imperium" "rand" (func $rand (result i32)))"#,
        &ask("(i32.rem_u (call $rand) (i32.const 5))"),
    ))
    .unwrap();
    let run = |seed| {
        let mut behaviour = Behaviour::load(&wat, seed).unwrap();
        (0..32)
            .map(|_| behaviour.tick(&IDLE).unwrap())
            .collect::<Vec<_>>()
    };
    assert_eq!(run(1), run(1));
    assert_ne!(run(1), run(2));
}

#[test]
fn a_behaviour_that_fails_stays_stopped() {
    for (body, reason) in [
        ("(loop br 0)", "used up its fuel"),
        ("unreachable", "trapped"),
        ("(i32.store (i32.const 64) (i32.const 5))", "does not exist"),
        (
            "(i32.store (i32.const 64) (i32.const -1))",
            "does not exist",
        ),
    ] {
        // It fails on its first tick only, so a second run would succeed.
        let body =
            format!("(if (i32.eqz (global.get 0)) (then (global.set 0 (i32.const 1)) {body}))");
        let mut behaviour = load(&with("(global (mut i32) (i32.const 0))", &body)).unwrap();
        let error = behaviour.tick(&IDLE).unwrap_err();
        assert!(error.contains(reason), "{error}");
        assert_eq!(
            behaviour.tick(&IDLE),
            Err("the behaviour is stopped".to_string()),
            "{reason}"
        );
    }
}

/// A package in `dir/pet` whose `pet.json` names `behaviour`.
fn package(dir: &Path, behaviour: &str) -> Pet {
    let pet = dir.join("pet");
    std::fs::create_dir_all(pet.join("strips")).unwrap();
    let bundled = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../pets/pixel-clawd");
    std::fs::copy(bundled.join("strips/idle.png"), pet.join("strips/idle.png")).unwrap();
    let manifest = serde_json::json!({
        "id": "pet", "spriteVersionNumber": 3, "cell": {"width": 32, "height": 32},
        "imperium": {"behaviour": behaviour, "scope": "global"},
    });
    std::fs::write(pet.join("pet.json"), manifest.to_string()).unwrap();
    Pet::load(&pet).unwrap()
}

/// A directory link `link` to `target`; a junction on Windows, which needs no privilege.
fn link_directory(target: &Path, link: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
    #[cfg(windows)]
    assert!(
        std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .args([link, target])
            .output()
            .unwrap()
            .status
            .success()
    );
}

#[test]
fn a_packages_behaviour_is_read_from_inside_its_folder_only() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path();
    let module = wat::parse_str(with("", "")).unwrap();
    let pet = package(dir, "walk.wasm");
    std::fs::write(dir.join("pet/walk.wasm"), &module).unwrap();
    Behaviour::of_pet(&pet, 0).unwrap().unwrap();

    // A file that would load, beside the pet folder.
    std::fs::create_dir(dir.join("outside")).unwrap();
    std::fs::write(dir.join("outside/walk.wasm"), &module).unwrap();
    link_directory(&dir.join("outside"), &dir.join("pet").join("link"));
    let absolute = dir.join("outside/walk.wasm").display().to_string();
    for name in [
        "../outside/walk.wasm",
        "link/walk.wasm",
        absolute.as_str(),
        "",
    ] {
        let error = Behaviour::of_pet(&package(dir, name), 0)
            .unwrap()
            .unwrap_err();
        assert!(error.contains("inside the pet folder"), "{name}: {error}");
    }

    std::fs::write(dir.join("pet/big.wasm"), vec![0; 5_000]).unwrap();
    let error = Behaviour::of_pet(&package(dir, "big.wasm"), 0)
        .unwrap()
        .unwrap_err();
    assert!(error.contains("at most 4096 bytes"), "{error}");
}
