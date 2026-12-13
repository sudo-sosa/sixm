//! How often each player is sent each thing near them.
//!
//! Everyone in a crowd is near everyone: sent all of it, a player's download
//! grows with the crowd and the server's upload with its square (40 players
//! together: 7.4 Mbit/s each, 300 in all, most of it body poses; 2026-12-12). So
//! each player has a feed: the nearest things come as often as they are sent,
//! the rest less often, and body poses only of the nearest [`POSE_THIRD`].
//!
//! The games need no word of this: they play states back on the sender's
//! clock and move between poses over the time between them. (Their report's
//! `lost` is gaps in the count, so it also counts what was left out here.)
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// How often the things near a player are put in order again.
pub const RANK_EVERY: Duration = Duration::from_millis(250);

/// The nearest this many players' poses come each time (~22 a second) ...
pub const POSE_FULL: usize = 4;
/// ... up to this many every other time, up to this many every third, and
/// the others' not at all: the game's own walking animation does for them.
pub const POSE_HALF: usize = 10;
pub const POSE_THIRD: usize = 20;
/// And by distance (m), whatever the order.
pub const POSE_NEAR: f32 = 40.0;
pub const POSE_MIDDLE: f32 = 60.0;
pub const POSE_FAR: f32 = 150.0;
/// The same for the bodies of people who are nobody's player. Players come
/// first: every other player near puts them one further back.
const PED_POSE: [usize; 3] = [2, 6, 12];

/// States (places, speeds) of things within this (m) come each time ...
pub const STATE_NEAR: f32 = 60.0;
/// ... within this ten times a second, and beyond ~7 times.
pub const STATE_MIDDLE: f32 = 150.0;
/// Past this many players (and other things) even the near ones' come ten
/// times a second.
const STATE_FULL: [usize; 2] = [20, 40];

/// A session of at most this many players is small: every player's state
/// comes each time at any distance, and every other player's body pose each
/// time within [`POSE_FAR`] and every other time out to [`SMALL_POSE_FAR`].
/// Six players' feeds cost each game about a megabit (2026-12-13), and
/// thinning them out is what let far players run dry of states and jump.
pub const SMALL_SESSION: usize = 6;
/// How far (m) players' poses come in a small session.
pub const SMALL_POSE_FAR: f32 = 300.0;
/// In a small session the states of other things (cars, people) come each
/// time within this (m), instead of [`STATE_NEAR`].
pub const SMALL_STATE_NEAR: f32 = STATE_MIDDLE;

/// Poses come ~45 ms apart and states 50: a little under twice and three
/// times that, so one that came early is not put off another turn.
const EACH: Duration = Duration::ZERO;
const POSE_OTHER: Duration = Duration::from_millis(70);
const POSE_EVERY_THIRD: Duration = Duration::from_millis(115);
const STATE_OTHER: Duration = Duration::from_millis(85);
const STATE_EVERY_THIRD: Duration = Duration::from_millis(135);

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Thing {
    Player(u32),
    Object(u32),
}

struct Slot {
    /// How far apart its poses may come; `None`: none do.
    pose: Option<Duration>,
    state: Duration,
    pose_sent: Option<Instant>,
    state_sent: Option<Instant>,
}

/// One player's feed.
#[derive(Default)]
pub struct Feed {
    slots: HashMap<Thing, Slot>,
    ranked: Option<Instant>,
    /// In a session of at most [`SMALL_SESSION`] players.
    small: bool,
}

/// Whether one may go now; notes it if so.
fn due(sent: &mut Option<Instant>, apart: Duration, now: Instant) -> bool {
    let due = sent.is_none_or(|t| now.saturating_duration_since(t) >= apart);
    if due {
        *sent = Some(now);
    }
    due
}

/// How far apart the poses of the `rank`th nearest, `d` m off, may come.
fn pose_apart(rank: usize, d: f32, [full, half, third]: [usize; 3]) -> Option<Duration> {
    if rank < full && d <= POSE_NEAR {
        Some(EACH)
    } else if rank < half && d <= POSE_MIDDLE {
        Some(POSE_OTHER)
    } else if rank < third && d <= POSE_FAR {
        Some(POSE_EVERY_THIRD)
    } else {
        None
    }
}

fn state_apart(rank: usize, d: f32, full: usize) -> Duration {
    if d > STATE_MIDDLE {
        STATE_EVERY_THIRD
    } else if d > STATE_NEAR || rank >= full {
        STATE_OTHER
    } else {
        EACH
    }
}

/// A player's pose and state spacing in a small session: states each time,
/// poses each time within [`POSE_FAR`] and every other time out to
/// [`SMALL_POSE_FAR`].
fn small_player(d: f32) -> (Option<Duration>, Duration) {
    let pose = if d <= POSE_FAR {
        Some(EACH)
    } else if d <= SMALL_POSE_FAR {
        Some(POSE_OTHER)
    } else {
        None
    };
    (pose, EACH)
}

/// Another thing's state spacing in a small session.
fn small_object_state(d: f32) -> Duration {
    if d > SMALL_STATE_NEAR {
        STATE_OTHER
    } else {
        EACH
    }
}

impl Feed {
    /// Whether this player is in a small session (at most [`SMALL_SESSION`]
    /// players); it counts from the next time things are put in order.
    pub fn set_small(&mut self, small: bool) {
        if self.small != small {
            self.small = small;
            self.ranked = None;
        }
    }

    /// Whether this player is in a small session.
    pub fn small(&self) -> bool {
        self.small
    }

    pub fn stale(&self, now: Instant) -> bool {
        self.ranked.is_none_or(|t| now.saturating_duration_since(t) >= RANK_EVERY)
    }

    /// Puts what is near in order: players and objects (those with a body to
    /// pose marked), each with its distance (m).
    pub fn rank(&mut self, now: Instant, mut players: Vec<(u32, f32)>, mut objects: Vec<(u32, f32, bool)>) {
        self.ranked = Some(now);
        let mut old = std::mem::take(&mut self.slots);
        players.sort_by(|a, b| a.1.total_cmp(&b.1).then(a.0.cmp(&b.0)));
        objects.sort_by(|a, b| a.1.total_cmp(&b.1).then(a.0.cmp(&b.0)));
        // One whose poses come keeps them until it is a few places past the
        // end: two about as far off would take turns, and flicker.
        let posed = |slot: Option<&Slot>, rank: usize, d: f32, places: [usize; 3]| {
            let [full, half, third] = places;
            let kept = slot.is_some_and(|s| s.pose.is_some());
            pose_apart(rank, d, [full, half, if kept { third + 4 } else { third }])
        };
        let mut put = |thing: Thing, old: Option<Slot>, pose, state| {
            let (pose_sent, state_sent) = old.map_or((None, None), |s| (s.pose_sent, s.state_sent));
            self.slots.insert(thing, Slot { pose, state, pose_sent, state_sent });
        };
        let crowd = players.iter().filter(|(_, d)| *d <= POSE_MIDDLE).count();
        let small = self.small;
        for (rank, (id, d)) in players.into_iter().enumerate() {
            let was = old.remove(&Thing::Player(id));
            let (pose, state) = if small {
                small_player(d)
            } else {
                let pose = posed(was.as_ref(), rank, d, [POSE_FULL, POSE_HALF, POSE_THIRD]);
                (pose, state_apart(rank, d, STATE_FULL[0]))
            };
            put(Thing::Player(id), was, pose, state);
        }
        let mut bodies = crowd / 2;
        for (rank, (id, d, body)) in objects.into_iter().enumerate() {
            let was = old.remove(&Thing::Object(id));
            let pose = if body {
                bodies += 1;
                posed(was.as_ref(), bodies - 1, d, PED_POSE)
            } else {
                None
            };
            let state =
                if small { small_object_state(d) } else { state_apart(rank, d, STATE_FULL[1]) };
            put(Thing::Object(id), was, pose, state);
        }
    }

    /// Whether a body pose of `thing`, `d` m off (`None`: not known yet),
    /// goes to this player now.
    pub fn pose(&mut self, thing: Thing, d: Option<f32>, now: Instant) -> bool {
        let player = matches!(thing, Thing::Player(_));
        let far = if self.small && player { SMALL_POSE_FAR } else { POSE_FAR };
        if d.is_some_and(|d| d > far) {
            return false;
        }
        // Not in order yet: seldom, until it is.
        let slot = self.slots.entry(thing).or_insert(Slot {
            pose: Some(POSE_EVERY_THIRD), state: EACH, pose_sent: None, state_sent: None,
        });
        slot.pose.is_some_and(|apart| due(&mut slot.pose_sent, apart, now))
    }

    /// Whether a state of `thing` goes to this player now. `changed`: more
    /// than its place and speed did (it fired, got into a car, was hurt).
    pub fn state(&mut self, thing: Thing, changed: bool, now: Instant) -> bool {
        let Some(slot) = self.slots.get_mut(&thing) else { return true };
        if changed {
            slot.state_sent = Some(now);
            return true;
        }
        due(&mut slot.state_sent, slot.state, now)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// How many of each player's poses and states come in ten seconds,
    /// players standing `apart` m from one another in a row.
    fn ten_seconds(players: u32, apart: f32) -> Vec<(usize, usize)> {
        let (mut feed, start) = (Feed::default(), Instant::now());
        let mut got = vec![(0, 0); players as usize];
        for ms in (0..10_000).step_by(5) {
            let now = start + Duration::from_millis(ms);
            if feed.stale(now) {
                feed.rank(now, (0..players).map(|i| (i, i as f32 * apart)).collect(), Vec::new());
            }
            for i in 0..players {
                let d = i as f32 * apart;
                if ms % 45 == 0 && feed.pose(Thing::Player(i), Some(d), now) {
                    got[i as usize].0 += 1;
                }
                if ms % 50 == 0 && feed.state(Thing::Player(i), false, now) {
                    got[i as usize].1 += 1;
                }
            }
        }
        got
    }

    #[test]
    fn few_players_near_get_everything() {
        for (poses, states) in ten_seconds(POSE_FULL as u32, 5.0) {
            assert_eq!((poses, states), (223, 200));
        }
    }

    #[test]
    fn a_crowd_costs_no_more_however_big() {
        let poses = |n| ten_seconds(n, 0.5).iter().map(|g| g.0).sum::<usize>();
        let (small, big, huge) = (poses(POSE_THIRD as u32), poses(40), poses(80));
        assert_eq!(big, huge);
        assert!(big <= small + 5, "{small} {big}");
        // Everything of 40 would be 223 each.
        assert!(big * 3 < 40 * 223, "{big}");
        // The nearest still come each time, then half, then a third, then none.
        let got = ten_seconds(40, 0.5);
        assert_eq!(got[POSE_FULL - 1].0, 223);
        assert!((105..=115).contains(&got[POSE_HALF - 1].0), "{}", got[POSE_HALF - 1].0);
        assert!((70..=80).contains(&got[POSE_THIRD - 1].0), "{}", got[POSE_THIRD - 1].0);
        assert_eq!(got[39].0, 0);
        // Everyone's place still does.
        assert!(got.iter().all(|g| g.1 >= 95));
    }

    #[test]
    fn far_states_thin_out_but_changes_come_at_once() {
        let got = ten_seconds(3, 100.0);
        assert_eq!(got[0].1, 200);
        assert!((95..=105).contains(&got[1].1), "{}", got[1].1);
        assert!((60..=70).contains(&got[2].1), "{}", got[2].1);
        let (mut feed, now) = (Feed::default(), Instant::now());
        feed.rank(now, vec![(1, 300.0)], Vec::new());
        assert!(feed.state(Thing::Player(1), false, now));
        assert!(!feed.state(Thing::Player(1), false, now));
        assert!(feed.state(Thing::Player(1), true, now));
    }

    #[test]
    fn one_at_the_end_of_the_order_does_not_flicker() {
        let (mut feed, now) = (Feed::default(), Instant::now());
        let row = |last: f32| (0..POSE_THIRD as u32 - 1).map(|i| (i, 1.0)).chain([(100, last), (101, 5.0)]).collect::<Vec<_>>();
        feed.rank(now, row(4.9), Vec::new());
        assert!(feed.pose(Thing::Player(100), Some(4.9), now));
        assert!(!feed.pose(Thing::Player(101), Some(5.0), now));
        feed.rank(now, row(5.1), Vec::new());
        assert!(feed.pose(Thing::Player(100), Some(5.1), now + Duration::from_secs(1)));
    }

    /// The same in a small session.
    fn ten_seconds_small(players: u32, apart: f32) -> Vec<(usize, usize)> {
        let (mut feed, start) = (Feed::default(), Instant::now());
        feed.set_small(true);
        let mut got = vec![(0, 0); players as usize];
        for ms in (0..10_000).step_by(5) {
            let now = start + Duration::from_millis(ms);
            if feed.stale(now) {
                feed.rank(now, (0..players).map(|i| (i, i as f32 * apart)).collect(), Vec::new());
            }
            for i in 0..players {
                let d = i as f32 * apart;
                if ms % 45 == 0 && feed.pose(Thing::Player(i), Some(d), now) {
                    got[i as usize].0 += 1;
                }
                if ms % 50 == 0 && feed.state(Thing::Player(i), false, now) {
                    got[i as usize].1 += 1;
                }
            }
        }
        got
    }

    #[test]
    fn a_small_session_sends_every_state_at_any_distance() {
        // Five others, 100 m apart: 0, 100, 200, 300 and 400 m off.
        let got = ten_seconds_small(SMALL_SESSION as u32 - 1, 100.0);
        assert!(got.iter().all(|g| g.1 == 200), "{got:?}");
        // Poses: each time within 150 m, every other time out to 300 m, none beyond.
        assert_eq!(got[0].0, 223);
        assert_eq!(got[1].0, 223);
        assert!((105..=115).contains(&got[2].0), "{}", got[2].0);
        assert!((105..=115).contains(&got[3].0), "{}", got[3].0);
        assert_eq!(got[4].0, 0);
    }

    #[test]
    fn a_small_session_no_longer_thins_out_far_states() {
        // What let far players run dry: beyond 150 m only every third state.
        let big = ten_seconds(3, 100.0);
        let small = ten_seconds_small(3, 100.0);
        assert!(big[2].1 < 75, "{}", big[2].1);
        assert_eq!(small[2].1, 200);
    }

    #[test]
    fn a_small_session_sends_things_each_time_a_little_farther() {
        let (mut feed, now) = (Feed::default(), Instant::now());
        feed.set_small(true);
        feed.rank(now, Vec::new(), vec![(1, 100.0, false), (2, 200.0, false)]);
        let later = now + Duration::from_millis(50);
        assert!(feed.state(Thing::Object(1), false, now));
        assert!(feed.state(Thing::Object(1), false, later));
        assert!(feed.state(Thing::Object(2), false, now));
        assert!(!feed.state(Thing::Object(2), false, later));
    }

    #[test]
    fn turning_small_on_or_off_puts_things_in_order_again() {
        let (mut feed, now) = (Feed::default(), Instant::now());
        feed.rank(now, vec![(1, 300.0)], Vec::new());
        assert!(!feed.stale(now));
        feed.set_small(true);
        assert!(feed.stale(now));
        feed.rank(now, vec![(1, 300.0)], Vec::new());
        feed.set_small(true);
        assert!(!feed.stale(now));
    }

    #[test]
    fn players_come_before_other_people() {
        let (mut feed, now) = (Feed::default(), Instant::now());
        let peds = |n: u32| (0..n).map(|i| (i, 1.0, true)).collect::<Vec<_>>();
        let posed = |feed: &mut Feed| (0..30).filter(|&i| feed.pose(Thing::Object(i), Some(1.0), now)).count();
        feed.rank(now, Vec::new(), peds(30));
        assert_eq!(posed(&mut feed), PED_POSE[2]);
        let mut feed = Feed::default();
        feed.rank(now, (0..40).map(|i| (i, 2.0)).collect(), peds(30));
        assert_eq!(posed(&mut feed), 0);
    }
}
