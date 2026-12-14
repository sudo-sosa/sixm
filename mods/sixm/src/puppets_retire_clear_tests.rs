//! A person taken away after the host stopped answering the immediate clear.
use super::*;
use std::cell::RefCell;
use std::ffi::{c_char, c_void};
use larp_mod_api::{Api, CommandFn, RawPad, RawRow, ScriptStartFn, TickFn, VERSION, natives as n};

#[derive(Default)]
struct Host { refuse: Vec<u64>, calls: Vec<u64> }
thread_local! { static HOST: RefCell<Host> = RefCell::new(Host::default()); }

extern "C" fn invoke(hash: u64, _args: *const u64, _count: u32, out: *mut u64) -> bool {
    let ok = HOST.with_borrow_mut(|h| {
        h.calls.push(hash);
        unsafe { std::ptr::write_bytes(out, 0, 4) };
        if h.refuse.contains(&hash) { return false; }
        match hash {
            n::PLAYER_PED_ID => unsafe { out.write(100); out.add(1).write(200); },
            n::DOES_ENTITY_EXIST => unsafe { out.write(1) },
            n::IS_PED_IN_ANY_VEHICLE | n::IS_PED_IN_COMBAT | n::IS_PED_IN_MELEE_COMBAT => {}
            n::CLEAR_PED_TASKS_IMMEDIATELY | n::CLEAR_PED_TASKS | n::SET_BLOCKING_OF_NON_TEMPORARY_EVENTS
            | n::SET_ENTITY_COLLISION | n::FREEZE_ENTITY_POSITION => {}
            _ => return false,
        }
        true
    });
    // What the task-order wrapper notes for every call it passes on.
    crate::native_task_order::answered(hash, ok);
    ok
}

macro_rules! unused {
    ($name:ident($($arg:ident: $ty:ty),*) -> $result:ty) => {
        extern "C" fn $name($($arg: $ty),*) -> $result { unreachable!("unexpected host callback") }
    };
}
extern "C" fn log(_module: *const c_char, _text: *const c_char) {}
unused!(register(_tick: TickFn, _user: *mut c_void) -> ());
unused!(key(_key: u32) -> bool);
unused!(native(_hash: u64) -> bool);
unused!(ticks() -> u64);
unused!(command(_name: *const c_char, _command: CommandFn, _user: *mut c_void) -> ());
unused!(reply(_text: *const c_char) -> ());
unused!(panel(_surface: u32, _columns: u16, _rows: *const RawRow, _count: u32) -> bool);
unused!(hide(_surface: u32) -> ());
unused!(notify(_text: *const c_char, _ms: u32) -> ());
unused!(toggle(_on: bool) -> ());
unused!(pad(_out: *mut RawPad) -> bool);
unused!(data() -> *const c_char);
unused!(seconds() -> f64);
unused!(script(_filter: ScriptStartFn, _user: *mut c_void) -> ());
unused!(typed(_out: *mut u32, _max: u32) -> u32);
static API: Api = Api {
    size: std::mem::size_of::<Api>() as u32, version: VERSION, log, on_tick: register,
    invoke, key_pressed: key, key_down: key, native_exists: native, tick_count: ticks,
    on_command: command, reply, show_panel: panel, hide_panel: hide, notify,
    capture_input: toggle, pad, pad_pressed: key, data_dir: data, on_unload: register,
    seconds, on_script_start: script, bare_content: toggle, want_text: toggle, typed,
};

#[test]
fn a_refused_immediate_clear_falls_back_to_the_gentle_one_but_not_on_the_person_it_faulted_on() {
    let m = Mod::new(&API, "retire-clear-test").unwrap();
    let retire_one = |low: u64, refuse: &[u64]| {
        let ped = Guid { low, high: low };
        HOST.with_borrow_mut(|h| *h = Host { refuse: refuse.to_vec(), calls: Vec::new() });
        let before = Instant::now();
        retire(&m, ped);
        let gentle = HOST.with_borrow(|h| h.calls.contains(&n::CLEAR_PED_TASKS));
        let from = RETIRED.lock().unwrap_or_else(|e| e.into_inner()).iter()
            .find(|(g, ..)| *g == ped).and_then(|r| r.1).expect("queued for deletion");
        RETIRED.lock().unwrap_or_else(|e| e.into_inner()).retain(|(g, ..)| *g != ped);
        (gentle, from.saturating_duration_since(before) >= UNCLEARED_HOLD)
    };
    let immediate = [n::CLEAR_PED_TASKS_IMMEDIATELY];
    // Answered: no gentle clear, the normal grace.
    assert_eq!(retire_one(9101, &[]), (false, false));
    // Its first refusal this run is the fault, on this person: no second
    // task native on it; the delete waits longer.
    assert_eq!(retire_one(9102, &immediate), (false, true));
    // Refused from then on: the gentle clear stands in, the normal grace.
    assert_eq!(retire_one(9103, &immediate), (true, false));
    // Both refused: nothing ended its tasks, so the delete waits longer.
    assert_eq!(retire_one(9104, &[n::CLEAR_PED_TASKS_IMMEDIATELY, n::CLEAR_PED_TASKS]), (true, true));
}

#[test]
fn the_gentle_clear_is_asked_for_only_after_a_later_refusal_of_the_immediate_one() {
    use crate::native_task_order::Refused;
    assert!(gentle_after(None), "no bookkeeping: ask");
    assert!(!gentle_after(Some(Refused { hash: n::CLEAR_PED_TASKS_IMMEDIATELY, first: true })));
    assert!(gentle_after(Some(Refused { hash: n::CLEAR_PED_TASKS_IMMEDIATELY, first: false })));
    assert!(!gentle_after(Some(Refused { hash: n::CLEAR_PED_TASKS, first: false })), "the stand-in was refused");
}
