//! Legacy Impact is a proposal only. Confirm local body, swing, life and damage.
use super::*;
use larp_net::ImpactKind;
use std::collections::BTreeMap;

pub(crate) fn push(delta: [f32;3]) -> Option<[f32;3]> {
    if !delta.iter().all(|v| v.is_finite()) { return None; }
    let [x,y,z] = delta;
    // Ignore vertical launches and falls. Preserve only bounded planar motion.
    if z.abs() > 3.0 { return None; }
    let length = x.hypot(y);
    if !length.is_finite() { return None; }
    let scale = 2.0 / length.max(2.0);
    Some([x*scale,y*scale,0.0])
}

const CUE: Duration = Duration::from_millis(1500);
const WAIT: Duration = Duration::from_millis(150);
const BLAME: Duration = Duration::from_millis(250);

#[derive(Default,Debug)]
pub(crate) struct Observation {
    previous: Option<(Guid, Guid, u64, Instant, Vector3, bool)>,
    confirmed: Option<Instant>,
}

impl Observation {
    // Life changes discard the entire Observation in puppets. A new,
    // incompatible loss invalidates attribution even within the same move.
    pub(crate) fn sample(&mut self, m: &Mod, ped: Guid, action: Option<u64>,
        aim: Option<(Guid, Guid)>, eligible: bool, blame: Option<Option<bool>>) -> Option<[f32;3]>
    {
        let old = std::mem::take(self);
        let id = action.filter(|_| eligible)?;
        let (me, target) = aim?;
        if target != ped || world::is_falling(m,ped) || world::is_in_air(m,ped) { return None; }
        let velocity = world::velocity_read(m,ped)?;
        let down = world::is_ragdoll(m,ped);
        self.observe(old, me, ped, id, Instant::now(), velocity, down, blame)
    }

    fn observe(&mut self, old: Self, me: Guid, ped: Guid, id: u64, now: Instant,
        velocity: Vector3, down: bool, blame: Option<Option<bool>>) -> Option<[f32;3]>
    {
        self.previous = Some((me, ped, id, now, velocity, down));
        let prior = old.previous.filter(|&(actor,body,serial,time,_,_)|
            (actor,body,serial) == (me,ped,id) && now.saturating_duration_since(time) <= WAIT);
        self.confirmed = match blame {
            Some(Some(false)) => Some(now),
            Some(_) => None,
            None => prior.as_ref().and(old.confirmed)
                .filter(|&at| now.saturating_duration_since(at) <= BLAME),
        };
        let (_,_,_,_,v,was_down) = prior?;
        if !down { return None; }
        self.confirmed.take()?;
        if was_down { return None; }
        push([velocity.x-v.x,velocity.y-v.y,velocity.z-v.z])
    }
}

#[derive(Clone,Copy)]
pub(super) struct Check {
    ped: Guid,
    actor: Guid,
    from: u32,
    cue: Instant,
    received: Instant,
    contact: Vector3,
    delta: [f32;3],
    hp: i32,
}

#[derive(Default)]
struct Gate {
    pending: Option<Check>,
    later_frame: bool,
    body: Option<Guid>,
    since: Option<Instant>,
    last: Option<Instant>,
    senders: BTreeMap<u32,Instant>,
    swings: BTreeMap<u32,(Guid,Instant)>,
    // Hit reactions (see `react`): their own limits, and the last car
    // impact from each sender.
    react_last: Option<Instant>,
    reacted: BTreeMap<u32,Instant>,
    contacts: BTreeMap<u32,Instant>,
}

impl Gate {
    fn ready(&self, from:u32, now:Instant) -> bool {
        self.limit(from, now).is_ok()
    }
    fn reserve(&mut self, from:u32, now:Instant) -> bool {
        if !self.ready(from,now) { return false; }
        self.last = Some(now);
        self.senders.retain(|_,t| now.saturating_duration_since(*t) < Duration::from_secs(3));
        self.senders.insert(from,now);
        true
    }
}

fn gate() -> std::sync::MutexGuard<'static,Gate> {
    static GATE: std::sync::LazyLock<Mutex<Gate>> = std::sync::LazyLock::new(Default::default);
    GATE.lock().unwrap_or_else(|e|e.into_inner())
}

impl Gate {
    fn take_later(&mut self) -> Option<Check> {
        if !self.later_frame { return None; }
        self.later_frame = false;
        self.pending.take()
    }

    fn rearm(&mut self, body: Option<Guid>, now: Instant) {
        self.body = body;
        self.since = body.map(|_| now);
        self.swings.clear();
        self.pending = None;
        self.later_frame = false;
        self.senders.retain(|_,t| now.saturating_duration_since(*t) < Duration::from_secs(3));
    }

    fn limit(&self, from: u32, now: Instant) -> Result<(), &'static str> {
        let age = |t| now.saturating_duration_since(t);
        if self.since.is_none_or(|t| age(t) < Duration::from_secs(2)) { return Err("grace"); }
        if self.last.is_some_and(|t| age(t) < Duration::from_secs(1)) { return Err("global-limit"); }
        if self.senders.get(&from).is_some_and(|&t| age(t) < Duration::from_secs(3)) { return Err("sender-limit"); }
        Ok(())
    }
}

pub(crate) fn connected() { *gate() = Gate::default(); }

pub(crate) fn reset(body: Option<Guid>) { gate().rearm(body, Instant::now()); }

pub(crate) fn swing(from:u32, actor:Option<Guid>) {
    let now = Instant::now();
    let mut g=gate();
    g.swings.retain(|_,(_,t)| now.saturating_duration_since(*t) <= CUE);
    g.swings.remove(&from);
    let cancelled = g.pending.is_some_and(|c| c.from == from);
    if cancelled { g.pending = None; g.later_frame = false; }
    if let Some(ped)=actor { g.swings.insert(from,(ped,now)); }
    drop(g);
    if cancelled { crate::stats::event("ev=fall refused reason=cue-invalidated".to_owned()); }
}

type Reason = &'static str;

fn local(m: &Mod, player: Guid) -> Result<(), Reason> {
    if !falls() { return Err("option"); }
    if crate::scene::alone() { return Err("scene"); }
    if !world::screen_faded_in(m) { return Err("fade"); }
    if !m.call(n::IS_GAMEPLAY_CAM_RENDERING,&Args::new()).is_some_and(|r|r.bool()) { return Err("camera"); }
    if game::player_ped(m) != Some(player) { return Err("body"); }
    if game::in_any_vehicle(m,player) != Some(false) { return Err("vehicle"); }
    if world::is_in_air(m,player) { return Err("air"); }
    Ok(())
}

impl Check {
    fn fresh(&self, now: Instant) -> Result<(), Reason> {
        if now.saturating_duration_since(self.cue) > CUE { return Err("cue-age"); }
        if now.saturating_duration_since(self.received) > WAIT { return Err("deadline"); }
        Ok(())
    }

    fn validate(&self, m: &Mod) -> Result<i32, Reason> {
        self.fresh(Instant::now())?;
        local(m, self.ped)?;
        if game::in_any_vehicle(m,self.actor) != Some(false) { return Err("actor-vehicle"); }
        if !world::health(m,self.actor).is_some_and(|h|h>0) { return Err("actor-life"); }
        let a = game::coords(m,self.actor).ok_or("actor-position")?;
        let b = game::coords(m,self.ped).ok_or("position")?;
        if !(a.distance(b) <= 4.0) { return Err("range"); }
        if !(b.distance(self.contact) <= 4.0) { return Err("contact"); }
        let hp = game::health(m,self.ped).ok_or("health")?;
        if life_sample(m,self.ped,Some(hp)) != Some(false) { return Err("life"); }
        let g = gate();
        if g.body != Some(self.ped) { return Err("binding"); }
        g.limit(self.from,Instant::now())?;
        Ok(hp)
    }
}

pub(super) fn before(m:&Mod, ped:Guid, from:u32, source:Option<Guid>, hit:&Impact) -> Result<Check, Reason> {
    if hit.kind != ImpactKind::Melee { return Err("kind"); }
    let (actor,cue) = gate().swings.remove(&from).ok_or("no-cue")?;
    if !hit.ragdoll || hit.damage <= 0 { return Err("proposal"); }
    if source != Some(actor) { return Err("source"); }
    if !hit.at.iter().all(|x| x.is_finite()) { return Err("coordinates"); }
    if hit.impulse[2] != 0.0 || !(hit.impulse[0].hypot(hit.impulse[1]) <= 2.001) { return Err("motion"); }
    let mut check = Check { actor, cue, from, ped, received: Instant::now(),
        contact: Vector3::new(hit.at[0],hit.at[1],hit.at[2]),
        delta: push(hit.impulse).ok_or("motion")?, hp: 0 };
    check.hp = check.validate(m)?;
    if world::is_ragdoll(m,ped) || !world::can_take_task(m,ped) { return Err("initial-busy"); }
    Ok(check)
}

fn decide(m: &Mod, c: Check, later: bool) -> Result<Reason, Reason> {
    let ped = c.ped;
    let hp = c.validate(m)?;
    if later && hp != c.hp { return Err("health-changed"); }
    if !later && hp >= c.hp { return Err("no-live-loss"); }
    let down = world::is_ragdoll(m,ped);
    if !down && !world::can_take_task(m,ped) { return Err("busy"); }
    if !world::in_melee_action(m,c.actor) {
        let stamp = crate::pose::assignment(c.from,c.actor,Some(c.cue));
        if stamp != Some(true) {
            if later { return Err(if stamp.is_none() { "pose-busy" } else { "no-replay" }); }
            let mut g = gate();
            if g.pending.is_some() { return Err("pending-full"); }
            // Freeze the post-loss HP. A subsequent change makes the original loss ambiguous.
            g.later_frame = false;
            g.pending = Some(Check { hp, ..c });
            return Ok("ev=fall pending reason=replay");
        }
    }
    let v = world::velocity_read(m,ped).ok_or("velocity")?;
    {
        let mut g = gate();
        let now = Instant::now();
        c.fresh(now)?;
        if g.body != Some(ped) { return Err("binding"); }
        if !g.reserve(c.from,now) { return Err("limit-changed"); }
    }
    if !down && !world::trigger_nm_ragdoll(m,ped,crate::takeoff::RAGDOLL_INITIAL_MIN_MS,crate::takeoff::RAGDOLL_INITIAL_MAX_MS) {
        return Err("title");
    }
    if c.delta != [0.;3] {
        let _ = world::set_velocity(m,ped,Vector3::new(v.x+c.delta[0],v.y+c.delta[1],v.z));
    }
    Ok(if down {"ev=fall taken reason=already-down"} else {"ev=fall taken reason=validated"})
}

fn report_result(m:&Mod, result:Result<Reason,Reason>) {
    match result {
        Ok(line) => m.log(line),
        Err(reason) => m.log(&format!("ev=fall refused reason={reason}")),
    }
}

pub(super) fn after(m:&Mod, baseline:Result<Check, Reason>) {
    report_result(m, baseline.and_then(|c| decide(m,c,false)));
}

// Mark the existing slot before draining events, not after publishing poses.
// The next frame gives the renderer a chance to write a new assignment.
pub(crate) fn begin_frame() {
    let mut g = gate();
    g.later_frame = g.pending.is_some();
}

// One bounded slot; take it before any lookup or native. Never replay damage.
pub(crate) fn finish(m:&Mod, view:&View) {
    let pending = gate().take_later();
    let Some(c) = pending else { return; };
    let result = (|| {
        c.fresh(Instant::now())?;
        if !view.players.contains_key(&c.from) || !view.states.get(&c.from)
            .is_some_and(|(s,_)| s.flags & larp_net::flags::DEAD == 0 && s.health > 0)
        { return Err("peer-life"); }
        if puppets::ped_of(c.from) != Some(c.actor) || !world::exists(m,c.actor) { return Err("actor-changed"); }
        decide(m,c,true)
    })();
    report_result(m,result);
}

// Hits that ask for no knockdown (bullets, car hits, lighter blows) get a
// short reaction on our own ped; the attacker sees it through our pose.
// No flinch clip is known in this title, so the reaction is a brief NM
// relax, kept for the heavier hits, and it never holds back a knockdown.
const REACT_MIN_MS: i32 = 600;
const REACT_MAX_MS: i32 = 1200;
/// Bullet hits below this get nothing (no flinch clip to play).
pub(crate) const BULLET_FLOOR: i32 = 34;
pub(crate) const MELEE_FLOOR: i32 = 10;
/// A car hit arrives as 1-damage impacts about every 100 ms. A pause this
/// long ends one contact.
const CONTACT_GAP: Duration = Duration::from_secs(1);

fn reacts_to(kind: ImpactKind, damage: i32, ragdoll: bool) -> Result<(), Reason> {
    if ragdoll { return Err("fall"); }
    match kind {
        ImpactKind::Bullet if damage >= BULLET_FLOOR => Ok(()),
        ImpactKind::Melee if damage >= MELEE_FLOOR => Ok(()),
        ImpactKind::Vehicle if damage > 0 => Ok(()),
        ImpactKind::Bullet | ImpactKind::Melee | ImpactKind::Vehicle => Err("light"),
        _ => Err("kind"),
    }
}

impl Gate {
    // Every car impact extends its contact. Only a contact's first may react.
    fn new_contact(&mut self, from: u32, now: Instant) -> bool {
        let ended = |t: Instant| now.saturating_duration_since(t) > CONTACT_GAP;
        let fresh = self.contacts.get(&from).is_none_or(|&t| ended(t));
        self.contacts.retain(|_,t| !ended(*t));
        self.contacts.insert(from, now);
        fresh
    }

    // The fall's grace and limits hold reactions back too, but reactions
    // keep their own, so a reaction never refuses a later knockdown.
    fn react_limit(&self, from: u32, now: Instant) -> Result<(), Reason> {
        self.limit(from, now)?;
        let age = |t| now.saturating_duration_since(t);
        if self.react_last.is_some_and(|t| age(t) < Duration::from_secs(1)) { return Err("react-global-limit"); }
        if self.reacted.get(&from).is_some_and(|&t| age(t) < Duration::from_secs(3)) { return Err("react-sender-limit"); }
        Ok(())
    }

    fn react_reserve(&mut self, from: u32, now: Instant) -> bool {
        if self.react_limit(from, now).is_err() { return false; }
        self.react_last = Some(now);
        self.reacted.retain(|_,t| now.saturating_duration_since(*t) < Duration::from_secs(3));
        self.reacted.insert(from, now);
        true
    }

    // What a received hit asks for, before our ped is looked at.
    fn react_wanted(&mut self, from: u32, kind: ImpactKind, damage: i32, ragdoll: bool, now: Instant) -> Result<(), Reason> {
        reacts_to(kind, damage, ragdoll)?;
        if kind == ImpactKind::Vehicle && !self.new_contact(from, now) { return Err("same-contact"); }
        // A knockdown waiting for its later-frame decision has the ped.
        if self.pending.is_some() { return Err("fall-pending"); }
        self.react_limit(from, now)
    }
}

/// After the damage of a hit with no knockdown: a short reaction on `ped`,
/// gated like a fall (on foot, not down or busy, alive, grace, limits).
pub(super) fn react(m: &Mod, ped: Guid, from: u32, hit: &Impact) {
    if !hits() { return; }
    // Quiet until the limits allow one: these come many times a second.
    if gate().react_wanted(from, hit.kind, hit.damage, hit.ragdoll, Instant::now()).is_err() { return; }
    let result = (|| {
        {
            // Reserved first, so a refusal below also waits out the limits.
            let mut g = gate();
            if g.body != Some(ped) { return Err("binding"); }
            if !g.react_reserve(from, Instant::now()) { return Err("limit-changed"); }
        }
        local(m, ped)?;
        if world::is_ragdoll(m,ped) || !world::can_take_task(m,ped) { return Err("busy"); }
        let hp = game::health(m,ped).ok_or("health")?;
        if life_sample(m,ped,Some(hp)) != Some(false) { return Err("life"); }
        if !world::trigger_nm_ragdoll(m,ped,REACT_MIN_MS,REACT_MAX_MS) { return Err("title"); }
        Ok(())
    })();
    match result {
        Ok(()) => m.log(&format!("ev=hit-react taken kind={:?} damage={}", hit.kind, hit.damage)),
        Err(reason) => m.log(&format!("ev=hit-react refused reason={reason} kind={:?}", hit.kind)),
    }
}

#[test]
fn only_heavier_hits_that_ask_no_knockdown_get_a_reaction() {
    use ImpactKind::*;
    assert_eq!(reacts_to(Bullet, BULLET_FLOOR - 1, false), Err("light"));
    assert_eq!(reacts_to(Bullet, BULLET_FLOOR, false), Ok(()));
    assert_eq!(reacts_to(Melee, MELEE_FLOOR - 1, false), Err("light"));
    assert_eq!(reacts_to(Melee, MELEE_FLOOR, false), Ok(()));
    assert_eq!(reacts_to(Melee, 50, true), Err("fall"));
    assert_eq!(reacts_to(Vehicle, 1, false), Ok(()));
    assert_eq!(reacts_to(Vehicle, 0, false), Err("light"));
    for kind in [Push, Explosion, Other] { assert_eq!(reacts_to(kind, 100, false), Err("kind")); }
}

#[test]
fn a_car_hit_reacts_once_per_contact_not_once_per_impact() {
    let t = Instant::now();
    let ms = Duration::from_millis;
    let mut g = Gate { since: Some(t), ..Default::default() };
    let take = |g: &mut Gate, at: u64| {
        let now = t + ms(at);
        g.react_wanted(1, ImpactKind::Vehicle, 1, false, now).is_ok() && g.react_reserve(1, now)
    };
    // One contact: 1-damage impacts every 100 ms for 5 s, past every limit.
    let taken: Vec<u64> = (0..50).map(|i| 2000 + i * 100).filter(|&at| take(&mut g, at)).collect();
    assert_eq!(taken, vec![2000]);
    // Still inside the gap: the same contact.
    assert!(!take(&mut g, 6900 + 1000));
    // A pause longer than the gap: a new contact.
    assert!(take(&mut g, 7900 + 1001));
}

#[test]
fn reactions_keep_the_spawn_grace_and_their_limits() {
    let t = Instant::now();
    let s = Duration::from_secs;
    let ms = Duration::from_millis;
    let heavy = |g: &mut Gate, from, at| g.react_wanted(from, ImpactKind::Bullet, BULLET_FLOOR, false, at);
    let mut g = Gate { since: Some(t), ..Default::default() };
    assert_eq!(heavy(&mut g, 1, t + ms(1999)), Err("grace"));
    assert!(heavy(&mut g, 1, t + s(2)).is_ok());
    assert!(g.react_reserve(1, t + s(2)));
    // Anyone: 1 s. The same sender: 3 s.
    assert_eq!(heavy(&mut g, 2, t + ms(2999)), Err("react-global-limit"));
    assert!(heavy(&mut g, 2, t + s(3)).is_ok());
    assert_eq!(heavy(&mut g, 1, t + ms(4999)), Err("react-sender-limit"));
    assert!(heavy(&mut g, 1, t + s(5)).is_ok());
    // A knockdown holds that sender's reactions back as long as its own.
    assert!(g.reserve(3, t + s(10)));
    assert_eq!(heavy(&mut g, 3, t + s(12)), Err("sender-limit"));
}

#[test]
fn no_reaction_while_a_knockdown_awaits_its_decision() {
    let t = Instant::now();
    let s = Duration::from_secs;
    let ped = Guid { low: 3, high: 1 };
    let c = Check { ped, actor: Guid {low:4,high:1}, from:1, cue:t,
        received:t, contact:Vector3::new(0.,0.,0.), delta:[0.;3], hp:30 };
    let mut g = Gate { since: Some(t), pending: Some(c), ..Default::default() };
    // A bullet from someone else while player 1's knockdown is pending.
    assert_eq!(g.react_wanted(2, ImpactKind::Bullet, BULLET_FLOOR, false, t + s(5)), Err("fall-pending"));
    g.pending = None;
    assert!(g.react_wanted(2, ImpactKind::Bullet, BULLET_FLOOR, false, t + s(5)).is_ok());
}

#[test]
fn a_reaction_never_holds_back_a_knockdown() {
    let t = Instant::now();
    let s = Duration::from_secs;
    let mut g = Gate { since: Some(t), ..Default::default() };
    assert!(g.react_reserve(1, t + s(2)));
    assert!(g.ready(1, t + s(2)));
    assert!(g.reserve(1, t + s(2)));
}

#[test]
fn respawn_and_per_sender_limits_are_inclusive() {
    let t=Instant::now();
    let mut g=Gate{since:Some(t),..Default::default()};
    let s=Duration::from_secs;
    assert!(!g.reserve(1,t+s(1)));
    assert!(g.reserve(1,t+s(2)));
    assert!(!g.reserve(2,t+s(2)));
    assert!(g.reserve(2,t+s(3)));
    assert!(!g.reserve(1,t+s(4)));
    assert!(g.reserve(1,t+s(5)));
    assert!(!Gate::default().ready(1,t+s(20)));
}

#[test]
fn fall_only_uses_finite_bounded_horizontal_motion() {
    assert_eq!(push([f32::NAN,0.,0.]),None);
    assert_eq!(push([0.,0.,-6.]),None);
    assert_eq!(push([10.,0.,1.]),Some([2.,0.,0.]));
    assert_eq!(push([0.,0.,0.]),Some([0.;3]));
}

#[test]
fn reconnect_same_body_and_same_session_grace_are_distinct() {
    let t = Instant::now();
    let ms = Duration::from_millis;
    let body = Some(Guid { low: 3, high: 1 });
    let mut g = Gate::default();
    g.rearm(body, t);
    assert!(g.reserve(1,t+ms(2000)));
    g.rearm(None,t+ms(2100));
    g.rearm(body,t+ms(2200));
    assert!(!g.ready(2,t+ms(4199)));
    assert!(g.ready(2,t+ms(4200)));
    assert!(!g.ready(1,t+ms(4200)));
    assert!(g.ready(1,t+ms(5000)));
    let mut next = Gate::default();
    next.rearm(body,t+ms(2200));
    assert!(next.ready(1,t+ms(4200)));
}

#[test]
fn delayed_onset_needs_continuous_matching_blame() {
    let t = Instant::now();
    let ms = Duration::from_millis;
    let a = Guid { low: 1, high: 1 };
    let b = Guid { low: 2, high: 1 };
    let v = Vector3::new(0.,0.,0.);
    let sample = |actor,body,id,end,loss| {
        let mut o = Observation::default();
        for (at,blame) in [(0,Some(Some(false))), (125,None)] {
            let old = std::mem::take(&mut o);
            o.observe(old,a,b,1,t+ms(at),v,false,blame);
        }
        let old = std::mem::take(&mut o);
        o.observe(old,actor,body,id,t+ms(end),v,true,loss)
    };
    assert!(sample(a,b,1,250,None).is_some());
    assert!(sample(a,b,1,251,None).is_none());
    assert!(sample(a,b,2,240,None).is_none());
    assert!(sample(b,b,1,240,None).is_none());
    assert!(sample(a,a,1,240,None).is_none());
    assert!(sample(a,b,1,240,Some(Some(true))).is_none());
    assert!(sample(a,b,1,240,Some(None)).is_none());
}

#[test]
fn one_later_decision_has_two_independent_deadlines() {
    let t = Instant::now();
    let ms = Duration::from_millis;
    let ped = Guid { low: 3, high: 1 };
    let c = Check { ped, actor: Guid {low:4,high:1}, from:1, cue:t,
        received:t+ms(1350), contact:Vector3::new(0.,0.,0.), delta:[0.;3], hp:30 };
    let mut g = Gate { pending:Some(c), ..Default::default() };
    assert!(g.take_later().is_none());
    g.later_frame = true;
    let first = g.take_later().unwrap();
    assert!(first.fresh(t+ms(1500)).is_ok());
    assert!(g.take_later().is_none());
    assert_eq!(first.fresh(t+ms(1501)),Err("cue-age"));
    assert_eq!(Check{received:t,..c}.fresh(t+ms(151)),Err("deadline"));
    g.pending = Some(c);
    g.rearm(None,t);
    assert!(g.pending.is_none());
}
