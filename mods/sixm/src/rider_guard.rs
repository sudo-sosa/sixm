//! A passenger in another player's vehicle copy is not knocked off by
//! traffic only this game has.
//!
//! On a passenger's game the driver's bike is a simulated copy; it runs into
//! this game's own traffic, which the driver's game does not have, and the
//! game knocked the real passenger off (2026-12-13). While the local player
//! sits in a player's copy they cannot be knocked off, and the game's own
//! vehicles close by do not collide with the copy. Both end when the player
//! leaves the copy. Nothing here is sent: the driver's game is unchanged.
use std::sync::Mutex;
use std::time::{Duration, Instant};

use larp_mod_api::{Args, Guid, Mod, game, natives as n};

/// `SET_PED_CAN_BE_KNOCKED_OFF_VEHICLE` values (as in V; not yet checked live
/// in this title): 0 the game's default, 1 never.
const KNOCK_OFF_DEFAULT: i32 = 0;
const KNOCK_OFF_NEVER: i32 = 1;

/// How often, how far around the copy and how many at a time the game's own
/// vehicles are kept from colliding with it. The game drops the no-collision
/// flag once the two no longer touch, so it is asked again (as race.rs does).
const CLEAR_EVERY: Duration = Duration::from_secs(1);
const CLEAR_REACH: f32 = 60.0;
const CLEAR_MOST: usize = 16;

struct Guard {
    /// The local player's ped and the copy they ride in, once set.
    on: Option<(Guid, Guid)>,
    cleared_at: Option<Instant>,
}

static GUARD: Mutex<Guard> = Mutex::new(Guard { on: None, cleared_at: None });

fn guard() -> std::sync::MutexGuard<'static, Guard> {
    GUARD.lock().unwrap_or_else(|e| e.into_inner())
}

/// The local player `me` sits as a passenger in `copy`, another player's
/// vehicle copy: called each time the copy is steered.
pub(crate) fn riding(m: &Mod, me: Guid, copy: Guid) {
    let mut g = guard();
    if g.on == Some((me, copy)) {
        return;
    }
    if let Some((old, _)) = g.on.take() && old != me {
        release(m, old);
    }
    if m.call(n::SET_PED_CAN_BE_KNOCKED_OFF_VEHICLE, &Args::new().guid(me).int(KNOCK_OFF_NEVER)).is_some() {
        g.on = Some((me, copy));
        g.cleared_at = None;
        m.log("rider: in a player's vehicle copy, not knocked off until we leave it");
    }
}

/// Every frame: ends the guard once the player is out of the copy.
pub(crate) fn tick(m: &Mod) {
    tick_with(m, Instant::now(), crate::pool::vehicles);
}

fn tick_with(m: &Mod, now: Instant, around: impl FnOnce() -> Option<Vec<Guid>>) {
    let mut g = guard();
    let Some((me, copy)) = g.on else { return };
    match still_aboard(m, me, copy) {
        // A failed read is not proof the player got off: asked again next frame.
        None => {}
        Some(false) => {
            release(m, me);
            g.on = None;
            g.cleared_at = None;
            m.log("rider: out of the player's vehicle copy, can be knocked off again");
        }
        Some(true) => {
            if g.cleared_at.is_some_and(|t| now.saturating_duration_since(t) < CLEAR_EVERY) {
                return;
            }
            g.cleared_at = Some(now);
            drop(g);
            clear_traffic(m, copy, around);
        }
    }
}

/// Whether `me` is still the player and sits in `copy`; `None` if unread.
fn still_aboard(m: &Mod, me: Guid, copy: Guid) -> Option<bool> {
    if game::player_ped(m)? != me {
        return Some(false);
    }
    if !game::in_any_vehicle(m, me)? {
        return Some(false);
    }
    if crate::world::existence(m, copy) == Some(false) {
        return Some(false);
    }
    crate::world::vehicle_of(m, me).map(|v| v == copy)
}

fn release(m: &Mod, me: Guid) {
    if crate::world::existence(m, me) != Some(false) {
        let _ = m.call(n::SET_PED_CAN_BE_KNOCKED_OFF_VEHICLE, &Args::new().guid(me).int(KNOCK_OFF_DEFAULT));
    }
}

/// The game's own vehicles near the copy do not collide with it. Other
/// players' copies and shared cars are left alone: their hits are real.
fn clear_traffic(m: &Mod, copy: Guid, around: impl FnOnce() -> Option<Vec<Guid>>) {
    let Some(here) = game::coords(m, copy) else { return };
    let Some(all) = around() else { return };
    let mut done = 0;
    for other in all {
        if done >= CLEAR_MOST {
            break;
        }
        if other == copy
            || crate::objects::is_object(other)
            || crate::puppets::is_puppet(other)
            || crate::puppets::retired(other)
            || crate::is_ours(other)
            || !game::coords(m, other).is_some_and(|c| c.distance(here) < CLEAR_REACH)
        {
            continue;
        }
        let population = m.call(n::GET_ENTITY_POPULATION_TYPE, &Args::new().guid(other)).map(|r| r.int());
        if !crate::race::games_own(population) {
            continue;
        }
        let _ = m.call(n::SET_ENTITY_NO_COLLISION_ENTITY, &Args::new().guid(copy).guid(other).bool(true));
        let _ = m.call(n::SET_ENTITY_NO_COLLISION_ENTITY, &Args::new().guid(other).guid(copy).bool(true));
        done += 1;
    }
}

#[cfg(test)]
#[path = "rider_guard_tests.rs"]
mod tests;
