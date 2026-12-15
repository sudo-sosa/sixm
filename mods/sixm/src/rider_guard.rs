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

/// How often, how far around the copy and how many at a time (the nearest
/// first) the game's own vehicles are kept from colliding with it.
const CLEAR_EVERY: Duration = Duration::from_secs(1);
const CLEAR_REACH: f32 = 60.0;
const CLEAR_MOST: usize = 16;

/// `SET_ENTITY_NO_COLLISION_ENTITY`'s last argument, as race.rs found in the
/// game: false keeps two apart until changed (with true the two still hit
/// each other); true is the flag the game drops once the two no longer touch,
/// which is how race.rs lets a ghost car collide again.
const KEEP_APART: bool = false;
const COLLIDE_AGAIN: bool = true;

struct Guard {
    /// The local player's ped and the copy they ride in, once set.
    on: Option<(Guid, Guid)>,
    cleared_at: Option<Instant>,
    /// The game's own vehicles kept apart from that copy.
    apart: Vec<Guid>,
}

static GUARD: Mutex<Guard> = Mutex::new(Guard { on: None, cleared_at: None, apart: Vec::new() });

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
    if let Some((old, old_copy)) = g.on.take() {
        if old != me {
            release(m, old);
        }
        collide_again(m, old_copy, std::mem::take(&mut g.apart));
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
            collide_again(m, copy, std::mem::take(&mut g.apart));
            m.log("rider: out of the player's vehicle copy, can be knocked off again");
        }
        Some(true) => {
            if g.cleared_at.is_some_and(|t| now.saturating_duration_since(t) < CLEAR_EVERY) {
                return;
            }
            g.cleared_at = Some(now);
            let before = std::mem::take(&mut g.apart);
            drop(g);
            let apart = clear_traffic(m, copy, before, around);
            guard().apart = apart;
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

/// The game's own vehicles near the copy do not collide with it; those kept
/// apart `before` that are no longer near collide again. Other players'
/// copies and shared cars are left alone: their hits are real. Returns the
/// vehicles now kept apart.
fn clear_traffic(m: &Mod, copy: Guid, before: Vec<Guid>, around: impl FnOnce() -> Option<Vec<Guid>>) -> Vec<Guid> {
    let Some(here) = game::coords(m, copy) else { return before };
    let Some(all) = around() else { return before };
    let mut near: Vec<(f32, Guid)> = all
        .into_iter()
        .filter(|&other| {
            other != copy
                && !crate::objects::is_object(other)
                && !crate::puppets::is_puppet(other)
                && !crate::puppets::retired(other)
                && !crate::is_ours(other)
        })
        .filter_map(|other| game::coords(m, other).map(|c| (c.distance(here), other)))
        .filter(|&(d, _)| d < CLEAR_REACH)
        .collect();
    near.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut apart = Vec::new();
    for (_, other) in near {
        if apart.len() >= CLEAR_MOST {
            break;
        }
        let population = m.call(n::GET_ENTITY_POPULATION_TYPE, &Args::new().guid(other)).map(|r| r.int());
        if !crate::race::games_own(population) {
            continue;
        }
        no_collision(m, copy, other, KEEP_APART);
        apart.push(other);
    }
    collide_again(m, copy, before.into_iter().filter(|other| !apart.contains(other)));
    apart
}

fn no_collision(m: &Mod, a: Guid, b: Guid, flag: bool) {
    let _ = m.call(n::SET_ENTITY_NO_COLLISION_ENTITY, &Args::new().guid(a).guid(b).bool(flag));
    let _ = m.call(n::SET_ENTITY_NO_COLLISION_ENTITY, &Args::new().guid(b).guid(a).bool(flag));
}

/// Vehicles kept apart from `copy` collide with it again, as race.rs lets a
/// ghost car go: only while both still exist.
fn collide_again(m: &Mod, copy: Guid, apart: impl IntoIterator<Item = Guid>) {
    if crate::world::existence(m, copy) != Some(true) {
        return;
    }
    for other in apart {
        if crate::world::existence(m, other) == Some(true) {
            no_collision(m, copy, other, COLLIDE_AGAIN);
        }
    }
}

#[cfg(test)]
#[path = "rider_guard_tests.rs"]
mod tests;
