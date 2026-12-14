//! The passenger guard, against a fake game.
use super::*;
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::{c_char, c_void};
use larp_mod_api::{Api, CommandFn, RawPad, RawRow, ScriptStartFn, TickFn, VERSION};

#[derive(Default)]
struct Host {
    player: Option<Guid>,
    in_vehicle: Option<Guid>,
    population: HashMap<Guid, i32>,
    calls: Vec<(u64, Vec<u64>)>,
}
thread_local! { static HOST: RefCell<Host> = RefCell::new(Host::default()); }

fn guid_at(args: &[u64], at: usize) -> Guid {
    Guid { low: args[at], high: args[at + 1] }
}

extern "C" fn invoke(hash: u64, args: *const u64, count: u32, out: *mut u64) -> bool {
    HOST.with_borrow_mut(|h| {
        let args = unsafe { std::slice::from_raw_parts(args, count as usize) };
        h.calls.push((hash, args.to_vec()));
        unsafe { std::ptr::write_bytes(out, 0, 4) };
        let write = |g: Guid| unsafe { out.write(g.low); out.add(1).write(g.high); };
        match hash {
            n::PLAYER_PED_ID => { let Some(me) = h.player else { return false }; write(me); }
            n::IS_PED_IN_ANY_VEHICLE => unsafe { out.write(u64::from(h.in_vehicle.is_some())) },
            n::GET_VEHICLE_PED_IS_USING => { if let Some(car) = h.in_vehicle { write(car); } }
            n::DOES_ENTITY_EXIST => unsafe { out.write(1) },
            n::GET_ENTITY_COORDS => {}
            n::GET_ENTITY_POPULATION_TYPE => {
                let Some(&p) = h.population.get(&guid_at(args, 0)) else { return false };
                unsafe { out.write(p as u64) };
            }
            n::SET_PED_CAN_BE_KNOCKED_OFF_VEHICLE | n::SET_ENTITY_NO_COLLISION_ENTITY => {}
            _ => return false,
        }
        true
    })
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

/// The guard is one for the whole mod: its tests take turns.
static TURN: Mutex<()> = Mutex::new(());

const ME: Guid = Guid { low: 7101, high: 1 };
const COPY: Guid = Guid { low: 7201, high: 2 };

fn fresh(name: &str) -> (Mod, std::sync::MutexGuard<'static, ()>) {
    let turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
    *guard() = Guard { on: None, cleared_at: None };
    HOST.with_borrow_mut(|h| *h = Host { player: Some(ME), in_vehicle: Some(COPY), ..Host::default() });
    (Mod::new(&API, name).unwrap(), turn)
}

/// The values the knock-off native was given for `ME`, in order.
fn knock_offs() -> Vec<u64> {
    HOST.with_borrow(|h| h.calls.iter()
        .filter(|(hash, args)| *hash == n::SET_PED_CAN_BE_KNOCKED_OFF_VEHICLE && guid_at(args, 0) == ME)
        .map(|(_, args)| args[2]).collect())
}

fn no_collisions() -> Vec<(Guid, Guid)> {
    HOST.with_borrow(|h| h.calls.iter()
        .filter(|(hash, _)| *hash == n::SET_ENTITY_NO_COLLISION_ENTITY)
        .map(|(_, args)| (guid_at(args, 0), guid_at(args, 2))).collect())
}

#[test]
fn a_passenger_in_a_players_copy_is_not_knocked_off_until_they_leave_it() {
    let (m, _turn) = fresh("rider-guard-knock-off");
    let none = || Some(Vec::new());
    let now = Instant::now();
    riding(&m, ME, COPY);
    assert_eq!(knock_offs(), vec![KNOCK_OFF_NEVER as u64], "set once on boarding");
    // Steered again, still aboard: nothing new asked.
    riding(&m, ME, COPY);
    tick_with(&m, now, none);
    assert_eq!(knock_offs(), vec![KNOCK_OFF_NEVER as u64]);
    // Off the bike: back to the game's default, once.
    HOST.with_borrow_mut(|h| h.in_vehicle = None);
    tick_with(&m, now, none);
    tick_with(&m, now, none);
    assert_eq!(knock_offs(), vec![KNOCK_OFF_NEVER as u64, KNOCK_OFF_DEFAULT as u64]);
    assert!(guard().on.is_none());
}

#[test]
fn a_failed_read_of_the_seat_keeps_the_guard_and_another_vehicle_ends_it() {
    let (m, _turn) = fresh("rider-guard-unread");
    let none = || Some(Vec::new());
    let now = Instant::now();
    riding(&m, ME, COPY);
    // The player could not be read: not proof they got off.
    HOST.with_borrow_mut(|h| h.player = None);
    tick_with(&m, now, none);
    assert_eq!(knock_offs(), vec![KNOCK_OFF_NEVER as u64]);
    // In some other vehicle now: the guard ends.
    HOST.with_borrow_mut(|h| { h.player = Some(ME); h.in_vehicle = Some(Guid { low: 7301, high: 3 }); });
    tick_with(&m, now, none);
    assert_eq!(knock_offs(), vec![KNOCK_OFF_NEVER as u64, KNOCK_OFF_DEFAULT as u64]);
}

#[test]
fn only_the_games_own_traffic_by_the_copy_is_kept_from_it_once_a_second() {
    let (m, _turn) = fresh("rider-guard-traffic");
    let traffic = Guid { low: 7401, high: 4 };
    let scripted = Guid { low: 7402, high: 4 };
    HOST.with_borrow_mut(|h| { h.population.insert(traffic, 5); h.population.insert(scripted, 7); });
    let around = || Some(vec![COPY, traffic, scripted]);
    let now = Instant::now();
    // Not riding: nothing cleared.
    tick_with(&m, now, around);
    assert!(no_collisions().is_empty());
    riding(&m, ME, COPY);
    tick_with(&m, now, around);
    assert_eq!(no_collisions(), vec![(COPY, traffic), (traffic, COPY)], "both ways, traffic only");
    tick_with(&m, now + Duration::from_millis(500), around);
    assert_eq!(no_collisions().len(), 2, "not again within the second");
    tick_with(&m, now + CLEAR_EVERY, around);
    assert_eq!(no_collisions().len(), 4, "asked again after a second");
}
