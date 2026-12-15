//! Leaves ending another person's ragdoll to the game.
//!
//! The game updates people on its own workers while mods run. When someone
//! goes from limp back to animation, title+0x2D8FFD0 frees that person's
//! ragdoll buffer, with no lock. Some natives do the same at once, on our
//! thread. Both at a time crash the game: in a test our call saw the buffer
//! there, and gone a few instructions later (title+0x2D906F3, 2026-12-13;
//! also 0x276F0B, 0x2766E5, 0x276F17, 0x3BF4, 0x187FB).
//!
//! So while a person is limp, a native that would end it is not called: the
//! gentle `CLEAR_PED_TASKS` takes the place of the immediate one, and a move
//! or a seat is refused, as if the native had not answered. Callers retry.
//! Our own player is left alone: a teleport asked for while limp must work.

use std::sync::{OnceLock, atomic::{AtomicU32, Ordering}};

use larp_mod_api::{Guid, natives as n};

/// The person's index to its ragdoll component: 0, or a pointer.
const COMPONENT: usize = 0x50F_21C0;
/// A person's guid to its entity: 0, or a pointer.
const ENTITY: usize = 0x526_E340;
const COMPONENT_CODE: [u8; 16] = [0x89, 0xC8, 0x25, 0x00, 0x00, 0x3E, 0x00, 0x3D, 0x00, 0x00, 0x06, 0x00, 0x75, 0x3A, 0x81, 0xE1];
const ENTITY_CODE: [u8; 16] = [0x56, 0x48, 0x83, 0xEC, 0x20, 0xE8, 0x86, 0x8F, 0x1C, 0xFB, 0x48, 0x85, 0xC0, 0x74, 0x1E, 0x48];
const INDEX: usize = 0x9C;
const STATE: usize = 0x4AC;
/// `STATE`'s low four bits when a person is animated.
const ANIMATED: u32 = 5;

/// How often a call was held back or made gentle, for the log's summary.
pub(super) static HELD: AtomicU32 = AtomicU32::new(0);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Do { Call, Gently, NotNow }

// The host's false answer alone cannot tell a temporary hold from a
// disabled native. Observe one synchronous call, not the global log count.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Watch { Idle, Pending(u64, [u64; 2]), Held }

thread_local! {
    static WATCH: std::cell::Cell<Watch> = const { std::cell::Cell::new(Watch::Idle) };
}

fn observed(watch: Watch, hash: u64, guid: [u64; 2], what: Do) -> Watch {
    if watch != Watch::Pending(hash, guid) { return watch; }
    // Consume the match before a host callback can re-enter.
    if what == Do::NotNow { Watch::Held } else { Watch::Idle }
}

pub(super) fn held(hash: u64, ped: Guid, call: impl FnOnce()) -> bool {
    struct Restore(Watch);
    impl Drop for Restore {
        fn drop(&mut self) { WATCH.set(self.0); }
    }
    let _restore = Restore(WATCH.replace(Watch::Pending(hash, [ped.low, ped.high])));
    call();
    WATCH.get() == Watch::Held
}

/// The natives found to reach the free by direct calls. `SET_PED_CAN_RAGDOLL`
/// does too, when it switches the ragdoll off; the mod only switches it on.
fn ends_ragdoll(hash: u64) -> bool {
    matches!(hash, n::CLEAR_PED_TASKS_IMMEDIATELY | n::SET_ENTITY_COORDS | n::SET_ENTITY_COORDS_NO_OFFSET
        | n::_SET_ENTITY_COORDS_AND_HEADING | n::_SET_ENTITY_COORDS_AND_HEADING_NO_OFFSET | n::SET_PED_INTO_VEHICLE)
}

/// The free runs in states 3 to 7, less the animated one. The game sets the
/// state to 2 some calls before it frees the buffer, which this can't see.
/// The buffer itself is no sign: people in state 2 kept one for over 20 s
/// (2026-12-13), and would never be moved again.
fn limp(state: u32) -> bool {
    (3..=7).contains(&(state & 15)) && state & 15 != ANIMATED
}

/// `state` is asked only for a native that matters, `ours` only for a limp person.
fn decide(hash: u64, state: impl FnOnce() -> Option<u32>, ours: impl FnOnce() -> bool) -> Do {
    if !ends_ragdoll(hash) { return Do::Call; }
    let state = state();
    // State 2 comes some calls before the free. A move must still work there
    // (people sat in it for over 20 s), but the immediate clear has the gentle
    // one to fall back on: a private-build crash (2026-12-13, title+0x52965A4)
    // hit it while parking in a crowd.
    let limp_now = state.is_some_and(limp);
    let freeing_soon = state.is_some_and(|s| s & 15 == 2);
    if !(limp_now || (freeing_soon && hash == n::CLEAR_PED_TASKS_IMMEDIATELY)) || ours() { return Do::Call; }
    if hash == n::CLEAR_PED_TASKS_IMMEDIATELY { Do::Gently } else { Do::NotNow }
}

type Entity = unsafe extern "system" fn(*const u64) -> usize;
type Component = unsafe extern "system" fn(u32) -> usize;
static LOOKUPS: OnceLock<Option<(Entity, Component)>> = OnceLock::new();

fn lookups() -> Option<(Entity, Component)> {
    *LOOKUPS.get_or_init(|| {
        let base = crate::pool::title()?;
        (crate::pool::matches_code(ENTITY, &ENTITY_CODE) && crate::pool::matches_code(COMPONENT, &COMPONENT_CODE))
            // SAFETY: both entries were just matched in the build-checked title.
            .then(|| unsafe { (std::mem::transmute::<usize, Entity>(base + ENTITY), std::mem::transmute::<usize, Component>(base + COMPONENT)) })
    })
}

static LOOKUPS_SAID: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn lookups_line(matched: bool) -> &'static str {
    if matched { "limp-guard: state lookups matched this title: the guard reads states" }
    else { "limp-guard: state lookups did not match this title: the guard reads no state and lets every call through" }
}

/// For the startup line: whether the state lookups match, if the title is
/// mapped already (they are then kept for the guard); else said at first use.
pub(super) fn say_lookups(m: &larp_mod_api::Mod) {
    if crate::pool::title_if_there().is_none() {
        m.log("limp-guard: state lookups not checked yet (title not mapped); said at first use");
        return;
    }
    LOOKUPS_SAID.store(true, Ordering::Relaxed);
    m.log(lookups_line(lookups().is_some()));
}

/// `guid`'s ragdoll state; `None` for a car or an object, or on another build.
/// Call with the native lock held.
fn state(guid: [u64; 2]) -> Option<u32> {
    let (entity, component) = lookups()?;
    // SAFETY: what IS_PED_RAGDOLL does, under the same lock: guid to entity
    // (checked to be a person), its index to the component, then its state.
    let item = unsafe { entity(guid.as_ptr()) };
    // SAFETY: the component lookup of the build-checked title, given an index.
    read_state(item, |index| unsafe { component(index) })
}

/// The state behind `item`, read with copies that fail instead of faulting:
/// these reads run outside the host's fault catcher, where a bad pointer
/// would end the game with no line. `None` where a read fails.
fn read_state(item: usize, component: impl FnOnce(u32) -> usize) -> Option<u32> {
    let read = |at: usize| { let mut b = [0u8; 4]; crate::pool::copy(at, &mut b).then(|| u32::from_le_bytes(b)) };
    if item == 0 { return None; }
    let at = component(read(item.checked_add(INDEX)?)?);
    if at == 0 { return None; }
    read(at.checked_add(STATE)?)
}

// At startup there may not be a player yet. Only a positive match
// exempts a known limp ped; the next call asks again.
fn own_player(guid: [u64; 2], player: Guid) -> bool {
    player.is_some() && [player.low, player.high] == guid
}

// Diagnostic only: coalesce categories until the next mod tick. No extra
// entity reads, no log calls under native locks, no identifiers.
static ENABLED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static LAST: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);
static LEFT: AtomicU32 = AtomicU32::new(36_000);
pub(super) fn init_trace() {
    ENABLED.store(std::env::var("SIXM_LIMP_TRACE").as_deref() == Ok("1"), Ordering::Relaxed);
}

static SEEN: AtomicU32 = AtomicU32::new(0);

fn category(hash: u64) -> u32 {
    match hash {
        n::CLEAR_PED_TASKS_IMMEDIATELY => 1,
        n::SET_PED_INTO_VEHICLE => 2,
        _ => 4, // remaining guarded coordinate setters
    }
}

pub(super) fn flush(m: &larp_mod_api::Mod) {
    if !LOOKUPS_SAID.load(Ordering::Relaxed) && let Some(found) = LOOKUPS.get() {
        LOOKUPS_SAID.store(true, Ordering::Relaxed);
        m.log(lookups_line(found.is_some()));
    }
    let lines = LINES.try_lock().ok().map(|mut l| l.flush_lines(HELD.load(Ordering::Relaxed), std::time::Instant::now()));
    if let Some(lines) = lines {
        for line in lines { m.log(&line); }
    }
    if !ENABLED.load(Ordering::Relaxed) || SEEN.load(Ordering::Relaxed) == 0 { return; }
    {
        let Ok(mut last) = LAST.try_lock() else { return; };
        let now = std::time::Instant::now();
        if last.is_some_and(|t| now.duration_since(t).as_millis() < 100) { return; }
        if LEFT.load(Ordering::Relaxed) == 0 { return; }
        if LEFT.fetch_sub(1, Ordering::Relaxed) == 1 { ENABLED.store(false, Ordering::Relaxed); }
        *last = Some(now);
    }
    let bits = SEEN.swap(0, Ordering::Relaxed);
    if bits != 0 {
        m.log(&format!("limp-check: state2={} own_limp={} delete_ped={}",
            bits & 7, (bits >> 3) & 7, bits >> 6));
    }
}

#[cfg(test)]
#[test]
fn diagnostic_masks_keep_observations_separate() {
    let bits = category(n::SET_PED_INTO_VEHICLE) | category(n::SET_ENTITY_COORDS)
        | (category(n::CLEAR_PED_TASKS_IMMEDIATELY) << 3) | 64;
    assert_eq!((bits & 7, (bits >> 3) & 7, bits >> 6), (6, 1, 1));
}

/// One immediate clear asked for on a person not our own: the state the
/// guard read and what it did. In session 1 the guard let one through and
/// it faulted, with no state on record; so a let-through is written too.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Clear { n: u32, state: Option<u32>, what: Do }

impl Clear {
    fn line(&self) -> String {
        let state = self.state.map_or_else(|| "unread".to_owned(), |s| format!("{s:#x}"));
        let what = match self.what { Do::Call => "called", Do::Gently => "gentle clear instead", Do::NotNow => "held" };
        format!("limp-guard: immediate clear #{} on another person, state {state}: {what}", self.n)
    }
}

/// The lines for those clears: a burst is queued and flushed on a tick, a crowd
/// that keeps on is counted and summed up at a tick.
struct Lines { milli: u32, at: Option<std::time::Instant>, n: u32, skipped: [u32; 2], summed: Option<std::time::Instant>, held: u32, pending: Vec<Clear> }

impl Lines {
    const BURST: u32 = 30;
    const PER_SECOND: u32 = 3;
    const SUM_EVERY: std::time::Duration = std::time::Duration::from_secs(10);
    const fn new() -> Self { Self { milli: 0, at: None, n: 0, skipped: [0; 2], summed: None, held: 0, pending: Vec::new() } }

    fn take(&mut self, now: std::time::Instant) -> bool {
        let full = u64::from(Self::BURST) * 1000;
        let milli = self.at.map_or(full, |at| {
            (u64::from(self.milli) + now.saturating_duration_since(at).as_millis() as u64 * u64::from(Self::PER_SECOND)).min(full)
        });
        self.at = Some(now);
        let written = milli >= 1000;
        self.milli = (if written { milli - 1000 } else { milli }) as u32;
        written
    }

    /// The clear to note for `hash` on `guid`, and whether its line is kept
    /// for the next tick (else only counted). Only an immediate clear on a
    /// person not our own, let-throughs included.
    fn record(&mut self, hash: u64, own: bool, state: Option<u32>, what: Do, now: std::time::Instant) -> Option<(Clear, bool)> {
        if hash != n::CLEAR_PED_TASKS_IMMEDIATELY || own { return None; }
        self.n = self.n.wrapping_add(1);
        let clear = Clear { n: self.n, state, what };
        let kept = self.pending.len() < Self::BURST as usize && self.take(now);
        if kept { self.pending.push(clear); } else { self.skipped[usize::from(what != Do::Call)] += 1; }
        Some((clear, kept))
    }

    /// Takes a kept line back: written at once instead (see [`unanswered`]).
    fn drop_pending(&mut self, n: u32) {
        self.pending.retain(|c| c.n != n);
    }

    /// The kept lines, and the summary when one is due, for the tick.
    fn flush_lines(&mut self, held: u32, now: std::time::Instant) -> Vec<String> {
        let mut out: Vec<String> = self.pending.drain(..).map(|c| c.line()).collect();
        if let Some(sum) = self.sum(held, now) {
            out.push(sum);
        }
        out
    }

    /// Every [`Self::SUM_EVERY`] at most, when something is to be said.
    fn sum(&mut self, held: u32, now: std::time::Instant) -> Option<String> {
        if self.summed.is_some_and(|t| now.saturating_duration_since(t) < Self::SUM_EVERY) { return None; }
        if self.skipped == [0; 2] && held == self.held { return None; }
        self.summed = Some(now);
        let [called, gentle] = std::mem::take(&mut self.skipped);
        self.held = held;
        Some(format!("limp-guard: {} immediate clears on others not written since the last summary ({called} called, {gentle} made gentle); calls held back or made gentle this run: {held}", called + gentle))
    }
}

static LINES: std::sync::Mutex<Lines> = std::sync::Mutex::new(Lines::new());

thread_local! {
    /// The last immediate clear on another person on this thread, and
    /// whether its line was written. Lines are written at the tick, never
    /// before the call, so this is false until [`unanswered`] writes it.
    static LAST_CLEAR: std::cell::Cell<Option<(Clear, bool)>> = const { std::cell::Cell::new(None) };
}

/// The line for a clear that was not written, when its call then came back
/// unanswered for the first time: the fault, which needs its state on record.
fn late_line(last: Option<(Clear, bool)>, first: bool) -> Option<String> {
    let (clear, written) = last?;
    (!written && first).then(|| format!("{} (not written before; the call then came back unanswered for the first time)", clear.line()))
}

/// Called by the task-order wrapper when the immediate clear just checked
/// (or its gentle stand-in) came back unanswered.
pub(super) fn unanswered() {
    let first = crate::native_task_order::last_refusal().is_some_and(|r| r.first);
    let last = LAST_CLEAR.take();
    if let Some(line) = late_line(last, first) {
        if let Some((clear, _)) = last {
            LINES.lock().unwrap_or_else(|e| e.into_inner()).drop_pending(clear.n);
        }
        crate::native_task_order::say(&line);
    }
}

fn check_with(
    hash: u64,
    args: &[u64],
    read_state: impl FnOnce([u64; 2]) -> Option<u32>,
    player: impl FnOnce() -> Guid,
    lines: &std::sync::Mutex<Lines>,
) -> Do {
    if hash == n::DELETE_PED && ENABLED.load(Ordering::Relaxed) { SEEN.fetch_or(64, Ordering::Relaxed); }
    if !ends_ragdoll(hash) { return Do::Call; }
    // Whatever comes of it, an earlier clear is no longer the one this call's
    // answer is about.
    if hash == n::CLEAR_PED_TASKS_IMMEDIATELY { LAST_CLEAR.set(None); }
    if args.len() < 2 { return Do::Call; }
    let guid = [args[0], args[1]];
    let mut player = Some(player);
    let mut ask = move || own_player(guid, player.take().map_or(Guid::NONE, |p| p()));
    // Asked for every immediate clear, to know whose it is for the log; and
    // asked first: the state is read last, as near the call as it can be.
    let own = (hash == n::CLEAR_PED_TASKS_IMMEDIATELY).then(&mut ask);
    let sample = read_state(guid);
    let what = decide(hash, || sample, || own.unwrap_or_else(&mut ask));
    if let Some(own) = own {
        // Kept for the tick, not written here: a write between the read and
        // the call would hold the call back for as long as the file takes.
        let noted = lines.lock().unwrap_or_else(|e| e.into_inner()).record(hash, own, sample, what, std::time::Instant::now());
        LAST_CLEAR.set(noted.map(|(clear, _)| (clear, false)));
    }
    if ENABLED.load(Ordering::Relaxed) {
        if sample.is_some_and(|s| s & 15 == 2) {
            SEEN.fetch_or(category(hash), Ordering::Relaxed);
        } else if what == Do::Call && sample.is_some_and(limp) {
            SEEN.fetch_or(category(hash) << 3, Ordering::Relaxed);
        }
    }
    WATCH.set(observed(WATCH.get(), hash, guid, what));
    if what != Do::Call { HELD.fetch_add(1, Ordering::Relaxed); }
    what
}

/// What to do with a native call on the entity in its first two slots.
/// `player` asks the game who our own person is.
pub(super) fn check(hash: u64, args: &[u64], player: impl FnOnce() -> Guid) -> Do {
    check_with(
        hash,
        args,
        |guid| crate::pool::with_native_lock(|_| state(guid)).flatten(),
        player,
        &LINES,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_calls_that_end_a_ragdoll_of_someone_limp_are_held_back() {
        for s in [3, 4, 6, 7, 0x30 | 6] {
            assert_eq!(decide(n::CLEAR_PED_TASKS_IMMEDIATELY, || Some(s), || false), Do::Gently);
            assert_eq!(decide(n::SET_ENTITY_COORDS, || Some(s), || false), Do::NotNow);
            assert_eq!(decide(n::SET_PED_INTO_VEHICLE, || Some(s), || false), Do::NotNow);
            assert_eq!(decide(n::SET_ENTITY_COORDS, || Some(s), || true), Do::Call, "our own player");
        }
        for s in [0, 1, ANIMATED, 8, 0x10 | ANIMATED] {
            assert_eq!(decide(n::CLEAR_PED_TASKS_IMMEDIATELY, || Some(s), || false), Do::Call);
        }
        assert_eq!(decide(n::SET_ENTITY_COORDS, || None, || false), Do::Call, "a car, or another build");
    }

    #[test]
    fn about_to_free_clears_gently_but_still_moves() {
        for s in [2, 0x20 | 2] {
            assert_eq!(decide(n::CLEAR_PED_TASKS_IMMEDIATELY, || Some(s), || false), Do::Gently);
            assert_eq!(decide(n::SET_ENTITY_COORDS, || Some(s), || false), Do::Call);
            assert_eq!(decide(n::SET_PED_INTO_VEHICLE, || Some(s), || false), Do::Call);
            assert_eq!(decide(n::CLEAR_PED_TASKS_IMMEDIATELY, || Some(s), || true), Do::Call, "our own player");
        }
    }

    #[test]
    fn only_a_known_matching_player_can_move_while_limp() {
        let player = Guid { low: 7, high: 9 };
        let action = |ped, me| decide(n::SET_ENTITY_COORDS, || Some(6), || own_player(ped, me));
        assert_eq!(action([7, 9], Guid::NONE), Do::NotNow);
        assert_eq!(action([0, 0], Guid::NONE), Do::NotNow);
        assert_eq!(action([7, 8], player), Do::NotNow);
        assert_eq!(action([6, 9], player), Do::NotNow);
        assert_eq!(action([7, 9], player), Do::Call);
    }

    #[test]
    fn only_a_matching_hold_defers_boarding_not_a_disabled_host_native() {
        let seat = n::SET_PED_INTO_VEHICLE;
        let ped = [7, 9];
        let pending = Watch::Pending(seat, ped);
        assert_eq!(observed(pending, n::SET_ENTITY_COORDS, ped, Do::NotNow), pending);
        assert_eq!(observed(pending, seat, [7, 8], Do::NotNow), pending);
        assert_eq!(observed(pending, seat, ped, Do::NotNow), Watch::Held);
        let sent = observed(pending, seat, ped, Do::Call);
        assert_eq!(sent, Watch::Idle); // even if the host then returns false
        assert_eq!(observed(sent, seat, ped, Do::NotNow), Watch::Idle);
    }

    #[test]
    fn every_immediate_clear_on_another_person_is_on_record_even_when_let_through() {
        let now = std::time::Instant::now();
        let mut lines = Lines::new();
        let (clear, written) = lines.record(n::CLEAR_PED_TASKS_IMMEDIATELY, false, Some(ANIMATED), Do::Call, now).expect("a let-through is noted");
        assert!(written);
        assert_eq!(clear.line(), "limp-guard: immediate clear #1 on another person, state 0x5: called");
        let (gentle, _) = lines.record(n::CLEAR_PED_TASKS_IMMEDIATELY, false, Some(2), Do::Gently, now).unwrap();
        assert!(gentle.line().ends_with("state 0x2: gentle clear instead"), "{}", gentle.line());
        assert!(lines.record(n::CLEAR_PED_TASKS_IMMEDIATELY, false, None, Do::Call, now).unwrap().0.line().contains("state unread"));
        assert_eq!(lines.record(n::CLEAR_PED_TASKS_IMMEDIATELY, true, Some(6), Do::Call, now), None, "our own player");
        assert_eq!(lines.record(n::SET_ENTITY_COORDS, false, Some(6), Do::NotNow, now), None, "not a clear");
    }

    #[test]
    fn a_crowd_is_counted_not_written_but_the_line_before_a_fault_is_kept() {
        let t0 = std::time::Instant::now();
        let mut lines = Lines::new();
        let mut written = 0;
        let mut last = None;
        for i in 0..100 {
            let what = if i % 2 == 0 { Do::Call } else { Do::Gently };
            let noted = lines.record(n::CLEAR_PED_TASKS_IMMEDIATELY, false, Some(ANIMATED), what, t0).unwrap();
            written += usize::from(noted.1);
            last = Some(noted);
        }
        assert_eq!(written, Lines::BURST as usize, "a burst is written whole, then held to the rate");
        assert_eq!(lines.skipped, [35, 35]);
        // The tick writes the kept ones; a second later the rate allows a few more.
        assert_eq!(lines.pending.len(), Lines::BURST as usize);
        lines.pending.clear();
        let t1 = t0 + std::time::Duration::from_secs(1);
        let more = (0..10).filter(|_| lines.record(n::CLEAR_PED_TASKS_IMMEDIATELY, false, None, Do::Call, t1).unwrap().1).count();
        assert_eq!(more, Lines::PER_SECOND as usize);
        // The one not written is written after all when its call faults.
        let late = late_line(last, true).expect("kept for the fault");
        assert!(late.starts_with("limp-guard: immediate clear #100 "), "{late}");
        assert_eq!(late_line(last, false), None, "refused for the run already: not the fault");
        let (clear, _) = last.unwrap();
        assert_eq!(late_line(Some((clear, true)), true), None, "written already");
        // Summed up at a tick, at most every SUM_EVERY, with HELD.
        let sum = lines.sum(4, t1).expect("something to say");
        assert!(sum.starts_with("limp-guard: 77 immediate clears on others not written") && sum.ends_with("this run: 4"), "{sum}");
        assert_eq!(lines.sum(5, t1 + std::time::Duration::from_secs(1)), None, "not again so soon");
        assert_eq!(lines.sum(4, t1 + Lines::SUM_EVERY), None, "nothing new");
        assert!(lines.sum(5, t1 + Lines::SUM_EVERY).is_some(), "HELD moved");
    }

    #[test]
    fn the_guards_own_reads_fail_instead_of_faulting() {
        use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc, VirtualFree};
        // SAFETY: our own pages: the first committed, the second only reserved.
        let base = unsafe { VirtualAlloc(std::ptr::null(), 2 * 4096, MEM_RESERVE, PAGE_READWRITE) } as usize;
        assert!(base != 0 && !unsafe { VirtualAlloc(base as *const _, 4096, MEM_COMMIT, PAGE_READWRITE) }.is_null());
        let (item, component) = (base, base + 0x800);
        // SAFETY: inside the committed page.
        unsafe {
            *((item + INDEX) as *mut u32) = 7;
            *((component + STATE) as *mut u32) = 0x16;
        }
        assert_eq!(read_state(item, |i| if i == 7 { component } else { 0 }), Some(0x16));
        assert_eq!(read_state(item, |_| 0), None, "no component");
        assert_eq!(read_state(0, |_| unreachable!()), None);
        // A pointer into a page that is not there: a raw read would end the
        // test process here.
        let gone = base + 4096;
        assert_eq!(read_state(gone, |_| unreachable!()), None);
        assert_eq!(read_state(item, |_| gone), None);
        // SAFETY: the region allocated above.
        unsafe { VirtualFree(base as *mut _, 0, MEM_RELEASE) };
    }

    #[test]
    fn other_natives_cost_no_lookup() {
        assert_eq!(decide(n::SET_ENTITY_HEALTH, || unreachable!(), || unreachable!()), Do::Call);
        assert_eq!(check(n::SET_ENTITY_COORDS, &[1], || unreachable!()), Do::Call);
    }

    #[test]
    fn an_immediate_clear_reads_the_state_last_and_writes_nothing_before_the_call() {
        let lines = std::sync::Mutex::new(Lines::new());
        let order: std::cell::RefCell<Vec<&'static str>> = std::cell::RefCell::new(Vec::new());
        let ped = [11u64, 22u64];
        let me = Guid { low: 99, high: 99 };
        let action = check_with(
            n::CLEAR_PED_TASKS_IMMEDIATELY,
            &ped,
            |_| { order.borrow_mut().push("state"); Some(ANIMATED) },
            || { order.borrow_mut().push("player"); me },
            &lines,
        );
        assert_eq!(action, Do::Call);
        assert_eq!(*order.borrow(), ["player", "state"], "the state is read last, right before the call");
        // Its line waits for the tick; if the call faults first, it is
        // written then (and not again at the tick).
        assert!(late_line(LAST_CLEAR.get(), true).is_some());
        let flushed = lines.lock().unwrap().flush_lines(0, std::time::Instant::now());
        assert_eq!(flushed, ["limp-guard: immediate clear #1 on another person, state 0x5: called"]);
        assert!(lines.lock().unwrap().flush_lines(0, std::time::Instant::now()).is_empty());

        // The gentle stand-in the guard calls on its own keeps the clear it
        // stands in for: its fault is that clear's.
        let before = LAST_CLEAR.get();
        assert_eq!(check_with(n::CLEAR_PED_TASKS, &ped, |_| unreachable!(), || unreachable!(), &lines), Do::Call);
        assert_eq!(LAST_CLEAR.get(), before);
        // A clear with too few slots to read is no longer about the last one.
        assert_eq!(check_with(n::CLEAR_PED_TASKS_IMMEDIATELY, &[1], |_| unreachable!(), || unreachable!(), &lines), Do::Call);
        assert_eq!(LAST_CLEAR.get(), None);
    }

    #[test]
    fn a_line_kept_for_the_tick_is_written_once_when_its_call_faults() {
        let t0 = std::time::Instant::now();
        let mut lines = Lines::new();
        let (clear, kept) = lines.record(n::CLEAR_PED_TASKS_IMMEDIATELY, false, Some(ANIMATED), Do::Call, t0).unwrap();
        assert!(kept);
        lines.drop_pending(clear.n);
        assert!(lines.flush_lines(0, t0).is_empty(), "written at the fault, not again at the tick");
        // The queue never holds more than a burst: the rest are counted,
        // even when no tick has drained it by the time the rate refills.
        for _ in 0..(Lines::BURST + 5) {
            lines.record(n::CLEAR_PED_TASKS_IMMEDIATELY, false, None, Do::Call, t0 + std::time::Duration::from_secs(60));
        }
        assert_eq!(lines.pending.len(), Lines::BURST as usize);
        assert_eq!(lines.skipped, [5, 0]);
        for _ in 0..10 {
            lines.record(n::CLEAR_PED_TASKS_IMMEDIATELY, false, None, Do::Call, t0 + std::time::Duration::from_secs(120));
        }
        assert_eq!(lines.pending.len(), Lines::BURST as usize, "an undrained queue stays capped");
        assert_eq!(lines.skipped, [15, 0]);
    }
}
