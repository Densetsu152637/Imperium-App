//! The WebAssembly behaviour of a pet package, run by the daemon (`pet.json`'s
//! `imperium.behaviour`, docs/16-pets.md).
//!
//! The ABI and limits are those of `apps/desktop/src/mods/behaviour.js`, which runs the behaviours
//! of UI mods in the webview, with one difference: loops are allowed here, because the
//! interpreter meters fuel. The module is checked against every limit before anything of it is
//! compiled, fuel is set before it is instantiated, and every tick gets the same fuel. A module
//! that is refused, traps, runs out of fuel or asks for a reaction that does not exist is stopped
//! for good.

use std::fs::File;
use std::io::Read;
use std::path::{Component, Path};

use wasmi::{
    Caller, CompilationMode, Config, Engine, Linker, Memory, Module, Store, StoreLimits,
    StoreLimitsBuilder, TrapCode, TypedFunc,
};
use wasmparser::{
    BlockType, DataKind, ExternalKind, FunctionBody, Operator, Parser, Payload, TypeRef, ValType,
};

use crate::package::Pet;

/// Largest module, in bytes.
pub const MAX_BYTES: usize = 4096;
pub const MAX_FUNCTIONS: u32 = 64;
/// Locals per function, parameters included.
pub const MAX_LOCALS: u64 = 64;
pub const MAX_GLOBALS: u32 = 32;
/// Memory pages (64 KiB each), also the most a module may declare as its maximum.
pub const MAX_PAGES: u64 = 2;
/// The fuel of one tick, and of the instantiation.
pub const FUEL_PER_TICK: u64 = 100_000;
/// The memory a module needs at least, so the input and output words fit.
const MIN_MEMORY_BYTES: u64 = 128;
const PAGE_BYTES: u64 = 65_536;
/// The words the host clears before every tick.
const CLEARED_BYTES: usize = 128;
const OUTPUT_SHOT: usize = 16 * 4;

/// Animation indices of input word 3 (the pet's current one).
const ANIMATIONS: [&str; 21] = [
    "idle",
    "walk-right",
    "walk-left",
    "waving",
    "jumping",
    "failed",
    "waiting",
    "working",
    "review",
    "sleeping",
    "waking",
    "summoning",
    "celebrating",
    "confused",
    "eating",
    "fidget",
    "pop-out",
    "duck-in",
    "alert",
    "petted",
    "look",
];

/// The one-shots a behaviour may ask for: output word 16 is 0 (none) or a 1-based index.
const SHOTS: [&str; 4] = ["waving", "jumping", "celebrating", "fidget"];

/// What the host writes before a tick. Positions and bounds are zero in the daemon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Input<'a> {
    pub dt_ms: u64,
    /// The animation the pet shows.
    pub animation: &'a str,
    /// No session, request or schedule holds the pet.
    pub free: bool,
    /// Milliseconds since the last activity.
    pub quiet_ms: u64,
}

struct Host {
    rng: u32,
    limits: StoreLimits,
}

impl Host {
    /// `behaviour.js`'s seeded generator (mulberry32).
    fn next(&mut self) -> u32 {
        self.rng = self.rng.wrapping_add(0x6d2b_79f5);
        let mut t = self.rng;
        t = (t ^ (t >> 15)).wrapping_mul(t | 1);
        t ^= t.wrapping_add((t ^ (t >> 7)).wrapping_mul(t | 61));
        t ^ (t >> 14)
    }
}

/// A loaded behaviour.
pub struct Behaviour {
    store: Store<Host>,
    memory: Memory,
    tick: TypedFunc<(), ()>,
    ticks: u32,
    stopped: bool,
}

impl std::fmt::Debug for Behaviour {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Behaviour")
            .field("ticks", &self.ticks)
            .field("stopped", &self.stopped)
            .finish_non_exhaustive()
    }
}

impl Behaviour {
    /// The behaviour `pet` names, read once from its folder; `None` when it names none. The
    /// error says why it is refused and holds no path outside the package.
    pub fn of_pet(pet: &Pet, seed: u32) -> Option<Result<Self, String>> {
        let name = pet.behaviour.as_deref()?;
        Some(read_module(&pet.dir, name).and_then(|bytes| Self::load(&bytes, seed)))
    }

    /// Checks `bytes` against the limits, then compiles and instantiates them.
    pub fn load(bytes: &[u8], seed: u32) -> Result<Self, String> {
        check(bytes)?;
        let mut config = Config::default();
        config
            .consume_fuel(true)
            .allow_start_fn(false)
            .floats(false)
            .compilation_mode(CompilationMode::Eager);
        let engine = Engine::new(&config);
        let module = Module::new(&engine, bytes).map_err(|error| error.to_string())?;
        let limits = StoreLimitsBuilder::new()
            .memory_size((MAX_PAGES * PAGE_BYTES) as usize)
            .memories(1)
            .tables(0)
            .instances(1)
            .build();
        let mut store = Store::new(&engine, Host { rng: seed, limits });
        store.limiter(|host| &mut host.limits);
        // Before the instantiation, so nothing of the module ever runs unmetered.
        store
            .set_fuel(FUEL_PER_TICK)
            .map_err(|error| error.to_string())?;
        let mut linker = Linker::<Host>::new(&engine);
        linker
            .func_wrap("imperium", "rand", |mut caller: Caller<'_, Host>| -> i32 {
                caller.data_mut().next() as i32
            })
            .map_err(|error| error.to_string())?;
        let instance = linker
            .instantiate_and_start(&mut store, &module)
            .map_err(|error| error.to_string())?;
        let memory = instance
            .get_memory(&store, "memory")
            .ok_or("the module must export its memory as \"memory\"")?;
        let tick = instance
            .get_typed_func::<(), ()>(&store, "tick")
            .map_err(|error| error.to_string())?;
        Ok(Behaviour {
            store,
            memory,
            tick,
            ticks: 0,
            stopped: false,
        })
    }

    /// Runs one tick; the one-shot it asks for, if any. After an error the behaviour is stopped
    /// and runs nothing more.
    pub fn tick(&mut self, input: &Input<'_>) -> Result<Option<&'static str>, String> {
        if self.stopped {
            return Err("the behaviour is stopped".into());
        }
        let shot = self.run(input);
        self.stopped = shot.is_err();
        shot
    }

    fn run(&mut self, input: &Input<'_>) -> Result<Option<&'static str>, String> {
        let animation = ANIMATIONS
            .iter()
            .position(|name| *name == input.animation)
            .unwrap_or(0);
        // Words 6-11 (position and bounds) stay zero.
        let words = [
            1,
            input.dt_ms.min(1_000) as i32,
            self.ticks as i32,
            animation as i32,
            if input.free { 1 } else { 2 },
            input.quiet_ms.min(600_000) as i32,
        ];
        let data = &mut self.memory.data_mut(&mut self.store)[..CLEARED_BYTES];
        data.fill(0);
        for (slot, word) in data.as_chunks_mut::<4>().0.iter_mut().zip(words) {
            slot.copy_from_slice(&word.to_le_bytes());
        }
        self.ticks = self.ticks.wrapping_add(1);
        self.store
            .set_fuel(FUEL_PER_TICK)
            .map_err(|error| error.to_string())?;
        self.tick
            .call(&mut self.store, ())
            .map_err(|error| match error.as_trap_code() {
                Some(TrapCode::OutOfFuel) => {
                    format!("a tick used up its fuel ({FUEL_PER_TICK})")
                }
                _ => format!("trapped: {error}"),
            })?;
        let data = self.memory.data(&self.store);
        let mut word = [0; 4];
        word.copy_from_slice(&data[OUTPUT_SHOT..OUTPUT_SHOT + 4]);
        match i32::from_le_bytes(word) {
            0 => Ok(None),
            shot => usize::try_from(shot - 1)
                .ok()
                .and_then(|index| SHOTS.get(index))
                .map(|name| Some(*name))
                .ok_or_else(|| format!("asked for a reaction that does not exist ({shot})")),
        }
    }
}

/// The module `name` of the package in `dir`: a relative file name that stays inside the folder,
/// links followed. Read once, at most one byte more than a module may have.
fn read_module(dir: &Path, name: &str) -> Result<Vec<u8>, String> {
    let outside = "imperium.behaviour must name a file inside the pet folder";
    let relative = Path::new(name)
        .components()
        .all(|part| matches!(part, Component::Normal(_) | Component::CurDir));
    if name.is_empty() || !relative {
        return Err(outside.into());
    }
    let unreadable =
        |error: std::io::Error| format!("imperium.behaviour cannot be read: {}", error.kind());
    let root = dir.canonicalize().map_err(unreadable)?;
    let file = root.join(name).canonicalize().map_err(unreadable)?;
    if !file.starts_with(&root) {
        return Err(outside.into());
    }
    if !file.metadata().map_err(unreadable)?.is_file() {
        return Err("imperium.behaviour is not a file".into());
    }
    let mut bytes = Vec::new();
    File::open(&file)
        .map_err(unreadable)?
        .take(MAX_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(unreadable)?;
    Ok(bytes)
}

fn refuse<T>(reason: impl Into<String>) -> Result<T, String> {
    Err(reason.into())
}

fn unreadable(error: wasmparser::BinaryReaderError) -> String {
    format!("not a readable WebAssembly module: {}", error.message())
}

/// Every limit of the module, judged on its bytes alone: nothing is compiled.
fn check(bytes: &[u8]) -> Result<(), String> {
    if bytes.len() > MAX_BYTES {
        return refuse(format!("a behaviour may be at most {MAX_BYTES} bytes"));
    }
    // (parameters, has a result) per type.
    let mut types: Vec<(usize, bool)> = Vec::new();
    let mut imported = 0u32;
    // The type of every defined function.
    let mut functions: Vec<u32> = Vec::new();
    let mut memory = None;
    let mut globals = 0u32;
    let mut memory_export = None;
    let mut tick_export = None;
    let mut data_end = 0u64;
    // The functions each body calls.
    let mut calls: Vec<Vec<u32>> = Vec::new();
    for payload in Parser::new(0).parse_all(bytes) {
        match payload.map_err(unreadable)? {
            Payload::Version { .. }
            | Payload::CodeSectionStart { .. }
            | Payload::CustomSection(_)
            | Payload::End(_) => {}
            Payload::TypeSection(section) => {
                for ty in section.into_iter_err_on_gc_types() {
                    let ty = ty.map_err(unreadable)?;
                    let mut values = ty.params().iter().chain(ty.results());
                    if values.any(|value| *value != ValType::I32) || ty.results().len() > 1 {
                        return refuse("parameters and at most one result must be i32");
                    }
                    types.push((ty.params().len(), !ty.results().is_empty()));
                }
            }
            Payload::ImportSection(section) => {
                for import in section {
                    let import = import.map_err(unreadable)?;
                    let rand = import.module == "imperium"
                        && import.name == "rand"
                        && matches!(import.ty, TypeRef::Func(ty)
                            if types.get(ty as usize) == Some(&(0, true)));
                    imported += 1;
                    if !rand || imported > 1 {
                        return refuse(format!(
                            "the only import allowed is imperium.rand, once and returning an i32, \
                             not {}.{}",
                            import.module, import.name
                        ));
                    }
                }
            }
            Payload::FunctionSection(section) => {
                if section.count() > MAX_FUNCTIONS {
                    return refuse(format!(
                        "a behaviour may define at most {MAX_FUNCTIONS} functions"
                    ));
                }
                for ty in section {
                    functions.push(ty.map_err(unreadable)?);
                }
            }
            Payload::TableSection(_) => return refuse("tables are not allowed"),
            Payload::ElementSection(_) => return refuse("element segments are not allowed"),
            Payload::StartSection { .. } => return refuse("a start function is not allowed"),
            Payload::MemorySection(section) => {
                if section.count() != 1 || memory.is_some() {
                    return refuse("a behaviour has exactly one memory");
                }
                for ty in section {
                    let ty = ty.map_err(unreadable)?;
                    let bounded = ty
                        .maximum
                        .is_some_and(|max| max <= MAX_PAGES && ty.initial <= max);
                    if ty.memory64 || ty.shared || ty.page_size_log2.is_some() || !bounded {
                        return refuse(format!(
                            "the memory must declare a maximum of at most {MAX_PAGES} pages"
                        ));
                    }
                    if ty.initial * PAGE_BYTES < MIN_MEMORY_BYTES {
                        return refuse("the memory is too small for the input and output words");
                    }
                    memory = Some(ty.initial);
                }
            }
            Payload::GlobalSection(section) => {
                globals = globals.saturating_add(section.count());
                if globals > MAX_GLOBALS {
                    return refuse(format!(
                        "a behaviour may have at most {MAX_GLOBALS} globals"
                    ));
                }
                for global in section {
                    let global = global.map_err(unreadable)?;
                    if global.ty.content_type != ValType::I32 || global.ty.shared {
                        return refuse("globals must be i32");
                    }
                    constant(global.init_expr.get_operators_reader())?;
                }
            }
            Payload::ExportSection(section) => {
                for export in section {
                    let export = export.map_err(unreadable)?;
                    let name = export.name;
                    if name.is_empty()
                        || name.len() > 32
                        || !name.bytes().all(|b| b.is_ascii_graphic())
                    {
                        return refuse("an export name is 1 to 32 printable characters");
                    }
                    match export.kind {
                        ExternalKind::Func if name == "tick" => tick_export = Some(export.index),
                        ExternalKind::Memory if name == "memory" => {
                            memory_export = Some(export.index);
                        }
                        ExternalKind::Func | ExternalKind::Memory | ExternalKind::Global => {}
                        _ => return refuse("only functions, memory and globals may be exported"),
                    }
                }
            }
            Payload::CodeSectionEntry(body) => {
                let params = functions
                    .get(calls.len())
                    .and_then(|ty| types.get(*ty as usize))
                    .ok_or("the code section does not match the function section")?
                    .0;
                calls.push(check_body(&body, params)?);
            }
            Payload::DataSection(section) => {
                for data in section {
                    let data = data.map_err(unreadable)?;
                    let DataKind::Active {
                        memory_index: 0,
                        offset_expr,
                    } = data.kind
                    else {
                        return refuse("data segments must be active and in memory 0");
                    };
                    let offset = constant(offset_expr.get_operators_reader())?;
                    let offset =
                        u64::try_from(offset).map_err(|_| "a data segment's offset is negative")?;
                    data_end = data_end.max(offset + data.data.len() as u64);
                }
            }
            _ => return refuse("a section this host does not support"),
        }
    }
    let Some(pages) = memory else {
        return refuse("the module has no memory");
    };
    if data_end > pages * PAGE_BYTES {
        return refuse("a data segment does not fit in the memory");
    }
    if memory_export != Some(0) {
        return refuse("the module must export its memory as \"memory\"");
    }
    let Some(tick) = tick_export else {
        return refuse("the module must export a function \"tick\"");
    };
    let tick_type = tick
        .checked_sub(imported)
        .and_then(|index| functions.get(index as usize))
        .and_then(|ty| types.get(*ty as usize));
    if tick_type != Some(&(0, false)) {
        return refuse("tick must be a function of the module that takes and returns nothing");
    }
    if calls.len() != functions.len() {
        return refuse("the code section does not match the function section");
    }
    no_recursion(&calls, imported)
}

/// An `i32.const` and nothing else.
fn constant(mut operators: wasmparser::OperatorsReader<'_>) -> Result<i32, String> {
    let first = operators.read().map_err(unreadable)?;
    let second = operators.read().map_err(unreadable)?;
    match (first, second) {
        (Operator::I32Const { value }, Operator::End) if operators.eof() => Ok(value),
        _ => refuse("a global or a data offset starts from one i32 constant"),
    }
}

/// The locals and instructions of one function; the functions it calls.
fn check_body(body: &FunctionBody<'_>, params: usize) -> Result<Vec<u32>, String> {
    let mut locals = params as u64;
    for group in body.get_locals_reader().map_err(unreadable)? {
        let (count, ty) = group.map_err(unreadable)?;
        if ty != ValType::I32 {
            return refuse("locals must be i32");
        }
        locals = locals.saturating_add(u64::from(count));
    }
    if locals > MAX_LOCALS {
        return refuse(format!("a function has more than {MAX_LOCALS} locals"));
    }
    let mut calls = Vec::new();
    let mut operators = body.get_operators_reader().map_err(unreadable)?;
    while !operators.eof() {
        use Operator as Op;
        match operators.read().map_err(unreadable)? {
            Op::Block { blockty } | Op::Loop { blockty } | Op::If { blockty } => {
                if !matches!(blockty, BlockType::Empty | BlockType::Type(ValType::I32)) {
                    return refuse("a block may only be empty or return one i32");
                }
            }
            Op::Call { function_index } => calls.push(function_index),
            Op::MemorySize { mem: 0 }
            | Op::Unreachable
            | Op::Nop
            | Op::Else
            | Op::End
            | Op::Br { .. }
            | Op::BrIf { .. }
            | Op::BrTable { .. }
            | Op::Return
            | Op::Drop
            | Op::Select
            | Op::LocalGet { .. }
            | Op::LocalSet { .. }
            | Op::LocalTee { .. }
            | Op::GlobalGet { .. }
            | Op::GlobalSet { .. }
            | Op::I32Load { .. }
            | Op::I32Load8S { .. }
            | Op::I32Load8U { .. }
            | Op::I32Load16S { .. }
            | Op::I32Load16U { .. }
            | Op::I32Store { .. }
            | Op::I32Store8 { .. }
            | Op::I32Store16 { .. }
            | Op::I32Const { .. }
            | Op::I32Eqz
            | Op::I32Eq
            | Op::I32Ne
            | Op::I32LtS
            | Op::I32LtU
            | Op::I32GtS
            | Op::I32GtU
            | Op::I32LeS
            | Op::I32LeU
            | Op::I32GeS
            | Op::I32GeU
            | Op::I32Clz
            | Op::I32Ctz
            | Op::I32Popcnt
            | Op::I32Add
            | Op::I32Sub
            | Op::I32Mul
            | Op::I32DivS
            | Op::I32DivU
            | Op::I32RemS
            | Op::I32RemU
            | Op::I32And
            | Op::I32Or
            | Op::I32Xor
            | Op::I32Shl
            | Op::I32ShrS
            | Op::I32ShrU
            | Op::I32Rotl
            | Op::I32Rotr => {}
            other => return refuse(format!("instruction not allowed: {other:?}")),
        }
    }
    Ok(calls)
}

/// No function reaches itself (`calls` is indexed by defined function; at most 64 of them).
fn no_recursion(calls: &[Vec<u32>], imported: u32) -> Result<(), String> {
    fn visit(
        index: usize,
        calls: &[Vec<u32>],
        imported: u32,
        state: &mut [u8],
    ) -> Result<(), String> {
        match state[index] {
            1 => return refuse("recursion is not allowed"),
            2 => return Ok(()),
            _ => state[index] = 1,
        }
        for callee in &calls[index] {
            if let Some(defined) = callee.checked_sub(imported) {
                if defined as usize >= calls.len() {
                    return refuse("a call names a function that does not exist");
                }
                visit(defined as usize, calls, imported, state)?;
            }
        }
        state[index] = 2;
        Ok(())
    }
    // 0 new, 1 on the stack, 2 done.
    let mut state = vec![0; calls.len()];
    (0..calls.len()).try_for_each(|index| visit(index, calls, imported, &mut state))
}
