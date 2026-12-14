//! A copy's shot is fired only with the weapon in its hand, and the pistol
//! stands in for a weapon that never arrives.
use super::*;
use std::cell::RefCell;
use std::ffi::{c_char, c_void};
use larp_mod_api::{Api, CommandFn, RawPad, RawRow, ScriptStartFn, TickFn, VERSION, natives as n};

const RIFLE: u64 = 0x1234_5678;

/// The ped's weapons, those a give puts in its hand, and what was asked.
#[derive(Default)]
struct Host { held: Vec<u32>, arrives: Vec<u32>, gives: Vec<u32>, shots: Vec<u32>, logs: Vec<String> }
thread_local! { static HOST: RefCell<Host> = RefCell::new(Host::default()); }

extern "C" fn invoke(hash: u64, args: *const u64, count: u32, out: *mut u64) -> bool {
    let args = unsafe { std::slice::from_raw_parts(args, count as usize) };
    let ok = HOST.with_borrow_mut(|h| {
        unsafe { std::ptr::write_bytes(out, 0, 4) };
        match hash {
            // ped (2 slots), weapon, ...
            n::HAS_PED_GOT_WEAPON => {
                if h.held.contains(&(args[2] as u32)) { unsafe { out.write(1) } }
            }
            n::SET_CURRENT_PED_WEAPON => {}
            // ped (2 slots), then the descriptor: the weapon in its third slot.
            n::_GIVE_WEAPON_TO_PED_BY_DESCRIPTOR => {
                let w = args[4] as u32;
                h.gives.push(w);
                if h.arrives.contains(&w) { h.held.push(w); }
            }
            n::GET_ENTITY_COORDS => {}
            // from (2 slots), to (2 slots), damage, then the weapon.
            n::SHOOT_SINGLE_BULLET_BETWEEN_COORDS => h.shots.push(args[6] as u32),
            _ => return false,
        }
        true
    });
    crate::native_task_order::answered(hash, ok);
    ok
}

macro_rules! unused {
    ($name:ident($($arg:ident: $ty:ty),*) -> $result:ty) => {
        extern "C" fn $name($($arg: $ty),*) -> $result { unreachable!("unexpected host callback") }
    };
}
extern "C" fn log(_module: *const c_char, text: *const c_char) {
    let text = unsafe { std::ffi::CStr::from_ptr(text) }.to_string_lossy().into_owned();
    HOST.with_borrow_mut(|h| h.logs.push(text));
}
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

const PED: Guid = Guid { low: 7001, high: 7001 };

/// One tick of a firing player, as if both timers had run out.
fn tick(m: &Mod, p: &mut Puppet, want: u64) {
    p.armed_at = None;
    p.shot_at = None;
    arm_and_shoot(m, p, PED, want, Some(Vector3::new(10.0, 20.0, 1.0)));
}

fn shots() -> Vec<u32> { HOST.with_borrow(|h| h.shots.clone()) }

#[test]
fn a_weapon_drawn_again_after_another_arrived_is_asked_for_afresh() {
    let m = Mod::new(&API, "gunfire-test").unwrap();
    let other: u64 = 0x0bad_f00d;
    // The ped already holds the other weapon, so its first ask succeeds.
    HOST.with_borrow_mut(|h| *h = Host { held: vec![other as u32], arrives: vec![world::PISTOL as u32], ..Host::default() });
    let mut p = Puppet::new();
    // The rifle fails its tries; the pistol stands in.
    for _ in 0..=ARM_TRIES {
        tick(&m, &mut p, RIFLE);
    }
    assert_eq!(HOST.with_borrow(|h| h.gives.last().copied()), Some(world::PISTOL as u32));
    // The other weapon is drawn and in hand at once, then the rifle is drawn
    // again: asked for, not swapped for the pistol at once.
    tick(&m, &mut p, other);
    assert_eq!(p.weapon, other);
    tick(&m, &mut p, RIFLE);
    assert_eq!(HOST.with_borrow(|h| h.gives.last().copied()), Some(RIFLE as u32));
}

fn first_shot_lines() -> Vec<String> {
    HOST.with_borrow(|h| h.logs.iter().filter(|l| l.starts_with("puppet: first shot with")).cloned().collect())
}

#[test]
fn the_first_shot_with_each_weapon_in_hand_is_logged_once() {
    let m = Mod::new(&API, "gunfire-test").unwrap();
    let other: u64 = 0x0bad_f00d;
    HOST.with_borrow_mut(|h| *h = Host { arrives: vec![RIFLE as u32, other as u32], ..Host::default() });
    let mut p = Puppet::new();
    // Given, not yet in hand: no shot, no line.
    tick(&m, &mut p, RIFLE);
    assert_eq!(first_shot_lines(), Vec::<String>::new());
    // In hand: one line for the first shot, none for the shots after it.
    for _ in 0..3 {
        tick(&m, &mut p, RIFLE);
    }
    assert_eq!(shots().len(), 3);
    assert_eq!(first_shot_lines(), vec![format!("puppet: first shot with {RIFLE:#x} in hand (its player holds {RIFLE:#x})")]);
    // Another weapon drawn: its first shot gets its own line.
    tick(&m, &mut p, other);
    tick(&m, &mut p, other);
    tick(&m, &mut p, other);
    assert_eq!(first_shot_lines().len(), 2);
    assert!(first_shot_lines()[1].contains(&format!("{other:#x} in hand")));
}

#[test]
fn no_shot_is_fired_before_the_weapon_is_in_hand() {
    let m = Mod::new(&API, "gunfire-test").unwrap();
    HOST.with_borrow_mut(|h| *h = Host::default());
    let mut p = Puppet::new();
    // The rifle has not arrived yet, and fewer tries than the fallback needs.
    for _ in 0..ARM_TRIES - 1 {
        tick(&m, &mut p, RIFLE);
    }
    assert_eq!(HOST.with_borrow(|h| h.gives.clone()), vec![RIFLE as u32; usize::from(ARM_TRIES - 1)], "asked for the rifle each tick");
    assert_eq!(shots(), Vec::<u32>::new(), "no shot with an empty hand");
}

#[test]
fn a_shot_is_fired_once_the_weapon_is_in_hand() {
    let m = Mod::new(&API, "gunfire-test").unwrap();
    HOST.with_borrow_mut(|h| *h = Host { arrives: vec![RIFLE as u32], ..Host::default() });
    let mut p = Puppet::new();
    // First ask: the rifle is given and arrives later, so no shot yet.
    tick(&m, &mut p, RIFLE);
    assert_eq!(shots(), Vec::<u32>::new());
    // Next tick it is in hand: the shot is fired with it.
    tick(&m, &mut p, RIFLE);
    assert_eq!(p.weapon, RIFLE);
    assert_eq!(shots(), vec![RIFLE as u32]);
    // In hand, no more asks; one shot each tick.
    tick(&m, &mut p, RIFLE);
    assert_eq!(HOST.with_borrow(|h| h.gives.len()), 1);
    assert_eq!(shots(), vec![RIFLE as u32; 2]);
}

#[test]
fn the_pistol_stands_in_for_a_weapon_that_never_arrives() {
    let m = Mod::new(&API, "gunfire-test").unwrap();
    // Only the pistol arrives by descriptor.
    HOST.with_borrow_mut(|h| *h = Host { arrives: vec![world::PISTOL as u32], ..Host::default() });
    let mut p = Puppet::new();
    for _ in 0..ARM_TRIES {
        tick(&m, &mut p, RIFLE);
    }
    assert_eq!(shots(), Vec::<u32>::new(), "no shot while the rifle is still asked for");
    // The tries are used up: the pistol is given, then fired.
    tick(&m, &mut p, RIFLE);
    assert_eq!(HOST.with_borrow(|h| h.gives.last().copied()), Some(world::PISTOL as u32));
    tick(&m, &mut p, RIFLE);
    assert_eq!(p.weapon, world::PISTOL);
    assert_eq!(shots(), vec![world::PISTOL as u32]);
    // A new weapon from the player is asked for afresh.
    let other = 0x0bad_f00d;
    HOST.with_borrow_mut(|h| h.arrives.push(other as u32));
    tick(&m, &mut p, other);
    tick(&m, &mut p, other);
    assert_eq!(p.weapon, other);
    assert_eq!(shots().last().copied(), Some(other as u32));
}
