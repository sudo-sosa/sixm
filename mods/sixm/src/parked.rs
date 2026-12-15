//! Empty cars, shared with the people (`npcs`): a game shares those in the
//! spots it is in charge of, as vehicle objects marked [`PARKED_TAG`], and
//! clears its own elsewhere. Sitting in one takes it over like any shared car
//! ([`crate::objects`]).

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use larp_mod_api::natives as n;
use larp_mod_api::{Args, Guid, Mod, Vector3, game};
use larp_net::{Client, ObjectKind, PARKED_TAG, View};

use crate::{objects, puppets, world};

/// The most parked cars we share at once.
const MOST: usize = 80;
/// Looked at within this (m) of our player.
const LOOK: f32 = larp_net::server::RELEVANT;
/// Shared within this (m) of our player: short of where the server takes a
/// parked car from its owner again (see `npcs::MOVING_SHARE_RADIUS`).
pub(crate) const SHARE: f32 = larp_net::server::PED_FAR - crate::npcs::SHARE_MARGIN;
const NEW_PER_SCAN: usize = 4;
/// The most of our own cleared in one look.
const CLEAR_MOST: usize = 10;
const PENDING_WAIT: Duration = Duration::from_secs(5);

#[derive(Default)]
struct Parked {
    next_tag: u32,
    pending: HashMap<u32, (Guid, Instant, u64, [f32;3])>,
    /// Cars our player has sat in: never cleared.
    used: HashSet<String>,
}

static PARKED: Mutex<Option<Parked>> = Mutex::new(None);

fn with<R>(f: impl FnOnce(&mut Parked) -> R) -> R {
    f(PARKED.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(Parked::default))
}

/// Drop connection-scoped handle claims. Preserve the tag counter across reconnects.
pub fn clear() {
    with(|s| { s.pending.clear(); s.used.clear(); });
}

pub enum Claim { Bound(Guid), Defer, Reject }
fn matches_request(model:u64, pos:[f32;3], grant_model:u64, grant_pos:[f32;3]) -> bool {
    model != 0 && model == grant_model && pos == grant_pos
}
pub fn claim(m:&Mod, tag:u32, model:u64, pos:[f32;3]) -> Claim {
    let Some((g,_,asked,at))=with(|s| s.pending.get(&tag).copied()) else {return Claim::Reject};
    // Compare original request metadata, not the car's current position:
    // a player may already have entered and driven it away.
    if !matches_request(asked,at,model,pos) { return Claim::Reject }
    match world::existence(m,g) {
        Some(false)=>return Claim::Reject,
        None=>return Claim::Defer,
        Some(true)=>{}
    }
    match world::model_of(m,g) {
        None|Some(0)=>Claim::Defer,
        Some(actual) if actual==model=>{with(|s|s.pending.remove(&tag));Claim::Bound(g)}
        _=>Claim::Reject,
    }
}
pub fn pending_car(g:Guid)->bool { with(|s|s.pending.values().any(|(car,..)|*car==g)) }
/// Every tick: remembers what our player sits in.
pub fn note_used(m: &Mod, player: Guid) {
    if let Some(v) = world::vehicle_of(m, player) {
        with(|s| s.used.insert(v.to_string()));
    }
}

/// A stationary car of the game's own with every seat confirmed empty,
/// that nothing of ours claims. An unreadable native is not proof.
/// Cars a save put there count too: another player's save differs.
pub(crate) fn protected_car(g: Guid) -> bool {
    with(|s| s.used.contains(&g.to_string()) || s.pending.values().any(|(p, ..)| *p == g))
}

fn empty_car(m: &Mod, g: Guid) -> bool {
    !objects::is_object(g)
        && !puppets::is_puppet(g)
        && !crate::is_ours(g)
        && !protected_car(g)
        && world::exists(m, g)
        // A clone on its way or a mission vehicle is not ours to take.
        && m.call(n::IS_ENTITY_A_MISSION_ENTITY, &Args::new().guid(g)).is_some_and(|r| !r.bool())
        && stationary_and_unoccupied(m, g)
}

fn stationary_and_unoccupied(m: &Mod, g: Guid) -> bool {
    parked_and_empty(
            m.call(n::GET_ENTITY_SPEED, &Args::new().guid(g)).map(|r| r.float()),
            m.call(n::GET_VEHICLE_MAX_NUMBER_OF_PASSENGERS, &Args::new().guid(g)).map(|r| r.int()),
            |seat| world::seat_occupant(m, g, seat),
        )
}

fn parked_and_empty(
    speed: Option<f32>,
    passengers: Option<i32>,
    seat: impl FnMut(i32) -> Option<Option<Guid>>,
) -> bool {
    let Some(count) = passengers.and_then(crate::world::capped_passengers) else { return false };
    if !speed.is_some_and(|speed| (0.0..=0.35).contains(&speed)) { return false; }
    let mut seat = seat;
    (-1..count).all(|index| seat(index) == Some(None))
}

fn parked_should_release(seen: bool, share_traffic: bool) -> bool {
    !share_traffic || !seen
}

fn parked_scan_active(together: bool, share_traffic: bool) -> bool {
    together && share_traffic
}

/// From the population's tick. `together`: someone is near enough to share
/// with; `quiet`: none of ours is shared (a race without traffic);
/// `share_traffic`: whether traffic sharing (`sixm:traffic`) is enabled;
/// `ours_at`: whether a spot is in our charge; `seen`: whether another player
/// is near enough to see it.
#[allow(clippy::too_many_arguments)]
pub fn scan(m: &Mod, client: &Client, view: &View, together: bool, quiet: bool, share_traffic: bool, ours_at: &dyn Fn(Vector3) -> bool, seen: &dyn Fn(Vector3) -> bool, covered: &dyn Fn(u64, Vector3) -> bool, shared_vehicle_spot: &dyn Fn(Vector3) -> bool) {
    with(|s| s.pending.retain(|_, (_, at, ..)| at.elapsed() < PENDING_WAIT));
    let mine: Vec<(u32, [f32; 3])> = view
        .objects
        .values()
        .filter(|o| o.kind == ObjectKind::Vehicle && o.tag & PARKED_TAG != 0 && Some(o.owner) == view.id)
        .map(|o| (o.id, view.object_states.get(&o.id).map_or(o.pos, |s| s.0.pos)))
        .collect();
    // Ours that no one needs (or once traffic sharing is off): off the list,
    // the car staying here.
    for (id, p) in &mine {
        // Scope loss alone is not retirement: the original owner can still be
        // driving a car marked PARKED_TAG. Absence of a local handle is not
        // evidence that the car is empty, either; objects::tick handles loss.
        // `quiet`: none of ours is shared (a race without traffic).
        if (quiet || parked_should_release(seen(Vector3::new(p[0], p[1], p[2])), share_traffic))
            && objects::seat_vehicle(*id).is_some_and(|g| world::existence(m, g) == Some(true) && stationary_and_unoccupied(m, g))
        {
            client.remove_object(*id);
        }
    }
    if !parked_scan_active(together, share_traffic) {
        return;
    }
    let mut have = mine.len() + with(|s| s.pending.len());
    let mut added = 0;
    let mut cleared = 0;
    // Nearest first: what the cap leaves out is the farthest.
    let here = game::player_ped(m).and_then(|p| game::coords(m, p)).unwrap_or_default();
    let mut all: Vec<(f32, Guid, Vector3)> = crate::pool::vehicles().unwrap_or_default().into_iter().filter_map(|g| game::coords(m, g).map(|c| (c.distance(here), g, c))).collect();
    all.sort_by(|a, b| a.0.total_cmp(&b.0));
    for (far, g, c) in all {
        if far > LOOK { break; }
        // Moored boats stay each game's own: neither shared nor retired as
        // a duplicate. A boat spot makes a new boat as soon as its boat is
        // deleted, so a follower's retired duplicate came straight back, was
        // shared in turn, and the leader's went the same way: kayaks and
        // cruisers were shared ~100 times in 3 minutes, back and forth, and
        // piled up as duplicates (2026-12-11). A boat someone drives goes
        // with its driver like any vehicle.
        if world::model_of(m, g).is_some_and(|model| crate::flight::floats(m, model)) {
            continue;
        }
        if !empty_car(m, g) || world::model_of(m, g).is_some_and(|model| puppets::on_its_way(model, c)) {
            continue;
        }
        let Some(model) = world::model_of(m, g) else { continue };
        let duplicate = covered(model, c);
        let strict_follower = shared_vehicle_spot(c);
        let ours = ours_at(c);
        if strict_follower || !ours {
            // No model substitution. This path handles only fully verified
            // empty, non-mission cars with no local use or replication claim.
            if crate::npcs::can_retire_duplicate(strict_follower, ours, duplicate) && cleared < CLEAR_MOST && crate::npcs::clearing() {
                crate::npcs::delete_car(m, g);
                cleared += 1;
            }
            continue;
        }
        if far > SHARE || !seen(c) {
            continue;
        }
        if have >= MOST || added >= NEW_PER_SCAN {
            continue;
        }
        let tag = with(|s| {
            s.next_tag = (s.next_tag + 1) & !PARKED_TAG;
            let tag = s.next_tag | PARKED_TAG;
            s.pending.insert(tag, (g, Instant::now(),model,[c.x,c.y,c.z]));
            tag
        });
        client.share(ObjectKind::Vehicle, model, [c.x, c.y, c.z], world::heading(m, g).unwrap_or(0.0), tag);
        have += 1;
        added += 1;
    }
}

/// Cars of the game's own taken away for standing where a shared car is.
static SWEPT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
/// The most taken away in one sweep.
const SWEEP_MOST: usize = 4;

/// One car per spot: of the cars of one model within a metre of each other
/// one stays (a shared one if there is), and the others of the game's own
/// (bound to no shared object, no script's, empty and still) go: the same
/// car twice. Who owns a shared one does not matter. Copies released to the game when the mod went (it has no ticks
/// left to delete them) stood beside the next session's copies: 8 to 15
/// cars doubled after each reload (2026-12-12). Boats stay each game's own
/// (see `scan`).
pub fn sweep_doubles(m: &Mod) {
    if !crate::story::free(m) || !crate::npcs::clearing() { return; }
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    {
        let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        if last.is_some_and(|t| t.elapsed() < Duration::from_secs(1)) {
            return;
        }
        *last = Some(Instant::now());
    }
    let bound = objects::bound_vehicles();
    // Every car, the shared ones first: of two at one spot, the first kept.
    let mut cars: Vec<(Guid, u64, Vector3, bool)> = crate::pool::vehicles().unwrap_or_default().into_iter()
        .filter_map(|g| Some((g, world::model_of(m, g)?, game::coords(m, g)?, bound.contains(&g)))).collect();
    cars.sort_by_key(|c| !c.3);
    let mut kept: Vec<(u64, Vector3)> = Vec::new();
    let mut swept = 0u32;
    for (g, model, at, is_bound) in cars {
        let twice = kept.iter().any(|(md, c)| *md == model && c.distance(at) < 1.0);
        if !twice || is_bound {
            kept.push((model, at));
            continue;
        }
        if swept as usize >= SWEEP_MOST || crate::flight::floats(m, model) || !empty_car(m, g) {
            continue;
        }
        crate::npcs::delete_car(m, g);
        swept += 1;
    }
    if swept > 0 {
        let all = SWEPT.fetch_add(swept, std::sync::atomic::Ordering::Relaxed) + swept;
        m.log(&format!("parked: {swept} cars standing in shared cars taken away ({all} in all)"));
    }    sweep_people(m);
}

static PEOPLE_SWEPT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// What [`sweep_people`] makes of one person.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SweepRole {
    /// One of our copies: others of its model standing in it go.
    Copy,
    /// The game's own, nobody's: taken away when standing in a copy.
    Candidate,
    /// The game's own that we share as a walker: it is the original, never
    /// taken away from under its own object.
    Shared,
}

fn sweep_role(copy: bool, shared_by_us: bool) -> SweepRole {
    if copy {
        SweepRole::Copy
    } else if shared_by_us {
        SweepRole::Shared
    } else {
        SweepRole::Candidate
    }
}

/// The people [`sweep_people`] takes away: candidates standing within half a
/// metre of one of our copies of their model, for which `on_foot_unscripted`
/// holds, at most [`SWEEP_MOST`].
fn leftovers(
    people: &[(Guid, SweepRole, u64, Vector3)],
    mut on_foot_unscripted: impl FnMut(Guid) -> bool,
) -> Vec<Guid> {
    let mut out = Vec::new();
    for &(g, role, model, at) in people {
        if out.len() >= SWEEP_MOST {
            break;
        }
        if role != SweepRole::Candidate
            || !people.iter().any(|&(_, r, md, c)| {
                r == SweepRole::Copy && md == model && c.distance(at) < 0.5
            })
            || !on_foot_unscripted(g)
        {
            continue;
        }
        out.push(g);
    }
    out
}

/// Whether a person standing in one of our copies may be taken away: only
/// when the game answered that it is no mission's and on foot. A question
/// the game left unanswered (a refused native) keeps the person.
fn sweepable_ped(mission: Option<bool>, in_vehicle: Option<bool>) -> bool {
    mission == Some(false) && in_vehicle == Some(false)
}

/// A person that is never a leftover: a walker we share, our own hidden
/// character, or a body a player is about to be put into.
fn sweep_ped_protected(shared_by_us: bool, own_skin: bool, pending_player: bool) -> bool {
    shared_by_us || own_skin || pending_player
}

/// People the same way: a person of one of our copies' model standing in it
/// (within half a metre), nobody's and on foot, is a copy an earlier load
/// left behind. It is taken back and retired; the copy stays. A walker we
/// share is ours, not a leftover.
fn sweep_people(m: &Mod) {
    // Not knowing who we are, we could take ourselves for a leftover.
    let Some(player) = game::player_ped(m) else { return };
    let mut people: Vec<(Guid, SweepRole, u64, Vector3)> = Vec::new();
    for g in crate::pool::peds().unwrap_or_default() {
        if g == player || puppets::retired(g) {
            continue;
        }
        let (Some(model), Some(at)) = (world::model_of(m, g), game::coords(m, g)) else { continue };
        let copy = puppets::is_puppet(g) || crate::objects::is_object(g) || crate::is_ours(g);
        let protected = sweep_ped_protected(
            crate::npcs::is_shared(g),
            crate::skin::is_own(g),
            puppets::pending_player_ped(g, model, at),
        );
        people.push((g, sweep_role(copy, protected), model, at));
    }
    let gone = leftovers(&people, |g| {
        sweepable_ped(
            m.call(n::IS_ENTITY_A_MISSION_ENTITY, &Args::new().guid(g)).map(|r| r.bool()),
            game::in_any_vehicle(m, g),
        )
    });
    let mut swept = 0u32;
    for g in gone {
        m.call(n::SET_ENTITY_AS_MISSION_ENTITY, &Args::new().guid(g).bool(true).bool(true));
        puppets::retire(m, g);
        swept += 1;
    }
    if swept > 0 {
        let all = PEOPLE_SWEPT.fetch_add(swept, std::sync::atomic::Ordering::Relaxed) + swept;
        m.log(&format!("parked: {swept} people standing in our copies taken away ({all} in all)"));
    }
}

/// `mod sixm peds`: the game's people, and those shown twice (the same
/// model within half a metre: one person twice).
pub fn peds_report(m: &Mod) -> String {
    let player = game::player_ped(m);
    let (mut total, mut puppets_n, mut mission) = (0, 0, 0);
    let mut seen: Vec<(u64, Vector3, Guid)> = Vec::new();
    let mut pairs = Vec::new();
    let what = |g: Guid| format!("{:08x} {}{}", g.high as u32,
        if puppets::is_puppet(g) { "p" } else { "-" },
        if m.call(n::IS_ENTITY_A_MISSION_ENTITY, &Args::new().guid(g)).is_some_and(|r| r.bool()) { " m" } else { "" });
    for g in crate::pool::peds().unwrap_or_default() {
        if Some(g) == player || !world::exists(m, g) {
            continue;
        }
        total += 1;
        if puppets::is_puppet(g) { puppets_n += 1; }
        if m.call(n::IS_ENTITY_A_MISSION_ENTITY, &Args::new().guid(g)).is_some_and(|r| r.bool()) { mission += 1; }
        let (Some(model), Some(at)) = (world::model_of(m, g), game::coords(m, g)) else { continue };
        if let Some((_, _, other)) = seen.iter().find(|(md, c, _)| *md == model && c.distance(at) < 0.5) {
            pairs.push(format!("[{} | {}]", what(*other), what(g)));
        }
        seen.push((model, at, g));
    }
    let doubled = pairs.len();
    pairs.truncate(6);
    format!("{total} people, {puppets_n} puppets or clones, {mission} a script's; {doubled} doubled (same model within 0.5 m){}{}\n{}",
        if pairs.is_empty() { "" } else { ": " }, pairs.join(" "), crate::leftovers::report())
}

/// `mod sixm vehicles`: what the game's vehicles are to us.
pub fn report(m: &Mod) -> String {
    let here = game::player_ped(m).and_then(|p| game::coords(m, p)).unwrap_or_default();
    let (mut total, mut exists, mut near, mut mission, mut moving, mut taken, mut empty) = (0, 0, 0, 0, 0, 0, 0);
    let mut seen: Vec<(u64, larp_mod_api::Vector3, Guid)> = Vec::new();
    let mut doubled = 0;
    let mut pairs = Vec::new();
    // What a car is to us: shared object id (or -), a script's (m), moving (v).
    let what = |g: Guid| format!("{}{}{}",
        crate::objects::object_id_for_vehicle(g).map_or("-".to_owned(), |id| id.to_string()),
        if m.call(n::IS_ENTITY_A_MISSION_ENTITY, &Args::new().guid(g)).is_some_and(|r| r.bool()) { " m" } else { "" },
        if world::speed(m, g) >= 0.3 { " v" } else { "" });
    for g in crate::pool::vehicles().unwrap_or_default() {
        total += 1;
        if !world::exists(m, g) {
            continue;
        }
        exists += 1;
        // The same model within a metre of another: one car shown twice.
        if let (Some(model), Some(at)) = (world::model_of(m, g), game::coords(m, g)) {
            if let Some((_, _, other)) = seen.iter().find(|(md, c, _)| *md == model && c.distance(at) < 1.0) {
                doubled += 1;
                if pairs.len() < 6 {
                    pairs.push(format!("[{} | {}]", what(*other), what(g)));
                }
            }
            seen.push((model, at, g));
        }
        if game::coords(m, g).is_some_and(|c| c.distance(here) < 150.0) {
            near += 1;
        }
        if m.call(n::IS_ENTITY_A_MISSION_ENTITY, &Args::new().guid(g)).is_some_and(|r| r.bool()) {
            mission += 1;
        } else if world::speed(m, g) >= 0.3 {
            moving += 1;
        } else if (-1..4).any(|seat| world::ped_in_seat(m, g, seat).is_some()) {
            taken += 1;
        } else {
            empty += 1;
        }
    }
    format!("{total} vehicles, {exists} exist, {near} within 150 m; {mission} a script's, {moving} moving, {taken} with someone in, {empty} empty; {doubled} doubled (same model within 1 m), {} taken away for doubling{}{}",
        SWEPT.load(std::sync::atomic::Ordering::Relaxed),
        if pairs.is_empty() { "" } else { ": " }, pairs.join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_tag_is_not_proof_of_the_same_vehicle() {
        let a=[10.0,20.0,30.0];
        assert!(matches_request(4,a,4,a));
        assert!(!matches_request(4,a,5,a));
        assert!(!matches_request(4,a,4,[11.0,20.0,30.0]));
        assert!(!matches_request(0,a,0,a));
    }
    #[test]
    fn moving_unknown_or_occupied_cars_are_not_parked_candidates() {
        assert!(parked_and_empty(Some(0.1), Some(6), |_| Some(None)));
        assert!(!parked_and_empty(Some(4.0), Some(6), |_| Some(None)));
        assert!(!parked_and_empty(None, Some(6), |_| Some(None)));
        assert!(!parked_and_empty(Some(0.0), None, |_| Some(None)));
        assert!(!parked_and_empty(Some(0.0), Some(6), |seat| (seat != 4).then_some(None)));
        let occupant = Guid { low: 42, high: 0 };
        assert!(!parked_and_empty(Some(0.0), Some(6), |seat| Some((seat == 5).then_some(occupant))));
    }

    /// The Dec 13 review: `sweep_people` had no `npcs::is_shared` test, so a
    /// walker we share, standing within 0.5 m of a same-model copy, was
    /// retired from under its own object.
    #[test]
    fn a_walker_we_share_standing_in_a_copy_is_not_swept_as_a_leftover() {
        let model = 0xA3D1_20E9_1264_C899;
        let at = Vector3::new(100.0, 200.0, 30.0);
        let near = Vector3::new(100.3, 200.0, 30.0);
        let copy = Guid { low: 1, high: 10 };
        let shared = Guid { low: 2, high: 20 };
        let leftover = Guid { low: 3, high: 30 };
        let people = vec![
            (copy, sweep_role(true, false), model, at),
            (shared, sweep_role(false, true), model, near),
            (leftover, sweep_role(false, false), model, near),
        ];
        assert_eq!(leftovers(&people, |_| true), vec![leftover]);

        // A copy is never swept, even when the walker check says so.
        assert_eq!(sweep_role(true, true), SweepRole::Copy);
        // Another model, too far, in a car or a script's: kept.
        let other_model = vec![people[0], (leftover, SweepRole::Candidate, model + 1, near)];
        assert!(leftovers(&other_model, |_| true).is_empty());
        let far = vec![people[0], (leftover, SweepRole::Candidate, model, Vector3::new(101.0, 200.0, 30.0))];
        assert!(leftovers(&far, |_| true).is_empty());
        assert!(leftovers(&people, |_| false).is_empty());
    }

    #[test]
    fn parked_scan_releases_idle_shares_and_stops_scanning_when_traffic_sharing_is_off() {
        assert!(parked_should_release(true, false), "release idle parked shares when traffic sharing turns off");
        assert!(parked_should_release(false, false));
        assert!(parked_should_release(false, true));
        assert!(!parked_should_release(true, true));
        assert!(!parked_scan_active(true, false), "do not share or clear parked cars when traffic sharing is off");
        assert!(!parked_scan_active(false, true));
        assert!(parked_scan_active(true, true));
    }

    #[test]
    fn a_person_is_swept_only_on_answers_and_never_our_own() {
        assert!(sweepable_ped(Some(false), Some(false)));
        assert!(!sweepable_ped(None, Some(false)), "mission question unanswered: kept");
        assert!(!sweepable_ped(Some(true), Some(false)), "a mission's");
        assert!(!sweepable_ped(Some(false), None), "vehicle question unanswered: kept");
        assert!(!sweepable_ped(Some(false), Some(true)), "in a vehicle");

        assert!(!sweep_ped_protected(false, false, false));
        assert!(sweep_ped_protected(true, false, false), "a walker we share");
        assert!(sweep_ped_protected(false, true, false), "our own hidden character");
        assert!(sweep_ped_protected(false, false, true), "a body a player is about to get");
        // A protected person standing in one of our copies stays.
        let copy = (Guid { low: 1, high: 1 }, SweepRole::Copy, 7, Vector3::new(0.0, 0.0, 0.0));
        let own = (Guid { low: 2, high: 2 }, sweep_role(false, sweep_ped_protected(false, true, false)), 7, Vector3::new(0.1, 0.0, 0.0));
        assert!(leftovers(&[copy, own], |_| true).is_empty());
    }
}
