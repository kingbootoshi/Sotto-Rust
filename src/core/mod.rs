use vstd::prelude::*;

verus! {

#[derive(Clone, Copy, PartialEq, Eq, Structural, Debug)]
pub enum Phase { Idle, Arming, Released, Recording }
#[derive(Clone, Copy, Debug)]
pub struct State { pub phase: Phase, pub id: u64, pub pressed: bool }
#[derive(Clone, Copy, Debug)]
pub enum Event { Down(bool, bool), Up(u64), Permission(u64, bool), Failed(u64), Interrupt(u64), Escape }
#[derive(Clone, Copy, PartialEq, Eq, Structural, Debug)]
pub enum Action { None, NotReady, Ask, Denied, Begin, BeginAndStop, Stop, Cancel }
pub struct Transition { pub next: State, pub action: Action }

pub open spec fn valid(s: State) -> bool {
    (s.phase != Phase::Idle ==> s.id > 0) && (s.phase == Phase::Released ==> !s.pressed)
}

pub fn initial() -> (s: State)
    ensures valid(s), s.phase == Phase::Idle, s.id == 0, !s.pressed,
{
    State { phase: Phase::Idle, id: 0, pressed: false }
}

pub open spec fn stale(s: State, e: Event) -> bool {
    match e {
        Event::Permission(id, _) => id != s.id || (s.phase != Phase::Arming && s.phase != Phase::Released),
        Event::Failed(id) => id != s.id || s.phase != Phase::Recording,
        Event::Interrupt(id) => id != s.id || s.phase != Phase::Recording,
        Event::Up(_) => !s.pressed,
        Event::Down(_, _) => s.pressed,
        Event::Escape => s.phase != Phase::Recording,
    }
}

pub fn step(s: State, e: Event) -> (r: Transition)
    requires valid(s),
    ensures
        valid(r.next), s.id <= r.next.id <= s.id + 1,
        r.next.id != s.id ==> s.phase == Phase::Idle && !s.pressed && e is Down,
        stale(s,e) ==> r.next == s && r.action == Action::None,
        r.action == Action::Stop || r.action == Action::Cancel ==>
            s.phase == Phase::Recording && r.next.phase == Phase::Idle && r.next.id == s.id,
        r.action == Action::Cancel ==> e == Event::Escape,
        r.action == Action::Begin ==> r.next.phase == Phase::Recording && s.phase != Phase::Recording,
        s.phase == Phase::Idle && !s.pressed && s.id < u64::MAX && e == Event::Down(true,true)
            ==> r.action == Action::Begin && r.next.pressed,
        s.phase == Phase::Recording && s.pressed && e is Up && e->Up_0 < 450000000
            ==> r.next.phase == Phase::Recording && !r.next.pressed && r.action == Action::None,
        r.action == Action::BeginAndStop ==> s.phase == Phase::Released && r.next.phase == Phase::Idle,
        r.action == Action::Ask ==> r.next.phase == Phase::Arming && s.phase == Phase::Idle,
        s.phase == Phase::Recording && s.pressed && e is Up ==>
            ((e->Up_0 >= 450000000) <==> r.action == Action::Stop),
        s.phase == Phase::Released && e == Event::Permission(s.id,true) ==> r.action == Action::BeginAndStop,
        s.phase == Phase::Recording && e == Event::Interrupt(s.id) ==> r.action == Action::Stop,
{
    let mut next = s;
    let mut action = Action::None;
    match e {
        Event::Down(ready, authorized) => {
            if !s.pressed && s.phase != Phase::Released {
                next.pressed = true;
                if s.phase == Phase::Recording {
                    next.phase = Phase::Idle;
                    action = Action::Stop;
                } else if s.phase == Phase::Idle && s.id < u64::MAX {
                    next.id = s.id + 1;
                    if !ready { action = Action::NotReady; }
                    else if authorized { next.phase = Phase::Recording; action = Action::Begin; }
                    else { next.phase = Phase::Arming; action = Action::Ask; }
                }
            }
        },
        Event::Up(ns) => {
            next.pressed = false;
            if s.pressed && ns >= 450000000 {
                if s.phase == Phase::Arming { next.phase = Phase::Released; }
                else if s.phase == Phase::Recording { next.phase = Phase::Idle; action = Action::Stop; }
            }
        },
        Event::Permission(id, granted) => {
            if id == s.id && (s.phase == Phase::Arming || s.phase == Phase::Released) {
                if !granted { next.phase = Phase::Idle; action = Action::Denied; }
                else if s.phase == Phase::Released { next.phase = Phase::Idle; action = Action::BeginAndStop; }
                else { next.phase = Phase::Recording; action = Action::Begin; }
            }
        },
        Event::Failed(id) => {
            if id == s.id && s.phase == Phase::Recording { next.phase = Phase::Idle; }
        },
        Event::Interrupt(id) => {
            if id == s.id && s.phase == Phase::Recording { next.phase = Phase::Idle; action = Action::Stop; }
        },
        Event::Escape => {
            if s.phase == Phase::Recording { next.phase = Phase::Idle; action = Action::Cancel; }
        },
    }
    Transition { next, action }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Disposition { Discard, Salvage, History, Deliver }

pub fn finish(cancel: bool, failed: bool, ns: u64, bytes: Option<u64>) -> (r: Disposition)
    ensures
        (r == Disposition::Deliver) <==> (!failed && !cancel && ns >= 250000000),
        (r == Disposition::History) <==> (!failed && cancel && ns > 50000000),
        r == Disposition::Discard ==> bytes is Some && bytes->0 < 8192,
        (r != Disposition::History && r != Disposition::Deliver) ==>
            ((r == Disposition::Discard) <==> (bytes is Some && bytes->0 < 8192)),
{
    if !failed && !cancel && ns >= 250000000 { Disposition::Deliver }
    else if !failed && cancel && ns > 50000000 { Disposition::History }
    else if let Some(n) = bytes {
        if n < 8192 { Disposition::Discard } else { Disposition::Salvage }
    } else { Disposition::Salvage }
}

pub fn rescue_take(decision: Disposition, failed: bool, cancel: bool) -> (r: bool)
    ensures r <==> (decision == Disposition::Salvage && failed && !cancel),
{
    matches!(decision, Disposition::Salvage) && failed && !cancel
}

pub fn may_copy(owner: u64, current: u64, start: i64, now: i64, nonempty: bool) -> (r: bool)
    ensures r <==> (owner == current && start >= 0 && start == now && nonempty),
{
    owner == current && start >= 0 && start == now && nonempty
}

pub fn claim<T>(slot: &mut Option<(u64, T)>, callback: u64) -> (r: Option<T>)
    ensures
        (r is Some) <==> (match *old(slot) {
            Some((owner, _)) => owner == callback,
            None => false,
        }),
        r is Some ==> *old(slot) == Some((callback, r->0)) && *final(slot) is None,
        r is None ==> *final(slot) == *old(slot),
{
    if let Some(entry) = slot.as_ref() {
        if entry.0 == callback {
            return Some(slot.take().unwrap().1);
        }
    }
    None
}

pub fn owns_overlay(current_id: u64, current_gen: u64, callback_id: u64, callback_gen: u64) -> (r: bool)
    ensures r <==> current_id == callback_id && current_gen == callback_gen,
{ current_id == callback_id && current_gen == callback_gen }

pub fn impact(elapsed_us: u64, deadline_us: u64, fired: bool) -> (r: bool)
    ensures r <==> !fired && elapsed_us >= deadline_us,
{ !fired && elapsed_us >= deadline_us }

pub fn enqueue(instant: bool, at_impact: bool) -> (r: bool)
    ensures r <==> (instant && !at_impact) || (!instant && at_impact),
{ instant != at_impact }

pub fn post(authorized: bool, copied: bool, nonempty: bool) -> (r: bool)
    ensures r <==> authorized && copied && nonempty,
{ authorized && copied && nonempty }

pub fn held_ns(down: u64, up: u64) -> (ns: u64)
    ensures
        up >= down ==> ns == up - down,
        up < down ==> ns == 0,
        (ns >= 450000000) <==> (up >= down + 450000000),
{ if up >= down { up - down } else { 0 } }

pub fn read_index(read: u64, write: u64) -> (r: u64)
    ensures
        read < write ==> read <= r <= write - 1 && 1 <= write - r <= 26,
        read < write ==> r + (write - r - 1) == write - 1,
        write > read + 26 ==> r == write - 26,
        write <= read + 26 ==> r == read,
{ if write > read && write - read > 26 { write - 26 } else { read } }

pub fn wave_start(available: usize, completed: usize, preview: bool) -> (start: usize)
    requires 1 <= available <= 26, completed <= 26,
    ensures
        26 - available <= start <= 26,
        26 - start == if completed + (preview as int) <= available {
            completed + (preview as int)
        } else { available as int },
        completed > 0 || preview ==> start < 26 && start + (26 - start - 1) == 25,
{
    let count = completed + (preview as usize);
    26 - if count < available { count } else { available }
}

pub fn slot(index: u64) -> (r: usize)
    ensures r < 64, r == index % 64,
{ (index % 64) as usize }

pub fn next_chunk(offset: u64, size: u32, len: u64) -> (r: Option<u64>)
    ensures
        (r is Some) <==> offset + 8 + size + size % 2 <= len,
        r is Some ==> offset < r->0 <= len && r->0 == offset + 8 + size + size % 2,
{
    let advance = 8u64 + size as u64 + (size % 2) as u64;
    if offset <= len && advance <= len - offset { Some(offset + advance) } else { None }
}

} // verus!

#[cfg(test)]
mod spots {
    use super::*;
    use vstd::pervasive::runtime_assert;
    verus! {
    /// pdd_spot: a delayed permission grant honors the long release.
    #[test]
    fn delayed_release() {
        let s = State { id: 1, phase: Phase::Released, pressed: false };
        let r = step(s, Event::Permission(1, true));
        runtime_assert(matches!(r.action, Action::BeginAndStop));
    }
    /// pdd_spot: an unknown file size never authorizes deletion.
    #[test]
    fn missing_size() {
        let r = finish(false, true, 0, None);
        runtime_assert(!matches!(r, Disposition::Discard));
    }
    /// pdd_spot: an old result cannot steal the retry's payload.
    #[test]
    fn retry_owner() {
        let mut slot = Some((2u64, 42u64));
        let late = claim(&mut slot, 1);
        runtime_assert(late.is_none());
        let current = claim(&mut slot, 2);
        runtime_assert(current.unwrap() == 42);
        let duplicate = claim(&mut slot, 2);
        runtime_assert(duplicate.is_none());
    }
    /// pdd_spot: a tap released before the threshold stays latched even if handled later.
    #[test]
    fn native_tap() {
        let down = step(initial(), Event::Down(true, true));
        let ns = held_ns(1000000000, 1449000000);
        let up = step(down.next, Event::Up(ns));
        runtime_assert(matches!(up.next.phase, Phase::Recording));
    }
    /// pdd_spot: the retained suffix crosses slot zero and ends at the newest level.
    #[test]
    fn wrapped_batch() {
        let start = read_index(5, 66);
        runtime_assert(start == 40);
        let last = slot(start + 25);
        runtime_assert(last == 1);
    }
    /// pdd_spot: six complete levels and a preview end at the live tip.
    #[test]
    fn wave_burst() {
        let start = wave_start(7, 6, true);
        runtime_assert(start == 19 && start + 6 == 25);
    }
    /// pdd_spot: an interrupted take with usable audio can copy but never deliver.
    #[test]
    fn interrupted_copy() {
        let d = finish(false, true, 90000000000, Some(8192));
        runtime_assert(matches!(d, Disposition::Salvage));
        let rescue = rescue_take(d, true, false);
        let copy = may_copy(4, 4, 0, 0, true);
        runtime_assert(rescue && copy);
    }
    /// pdd_refute: cancellation forbids rescue even on a write error.
    #[cfg(pdd_refute = "canceled_copy")]
    #[test]
    fn canceled_copy() {
        let d = finish(true, true, 90000000000, Some(8192));
        let copy = rescue_take(d, true, true);
        runtime_assert(copy);
    }
    /// pdd_refute: a newer recording owns the clipboard decision.
    #[cfg(pdd_refute = "stale_copy")]
    #[test]
    fn stale_copy() {
        let copy = may_copy(4, 5, 0, 0, true);
        runtime_assert(copy);
    }
    /// pdd_refute: recovery must not replace a newer clipboard item.
    #[cfg(pdd_refute = "changed_copy")]
    #[test]
    fn changed_copy() {
        let copy = may_copy(4, 4, 2, 3, true);
        runtime_assert(copy);
    }
    /// pdd_refute: a late handler cannot turn a 449 ms native interval into a hold.
    #[cfg(pdd_refute = "false_hold")]
    #[test]
    fn false_hold() {
        let down = step(initial(), Event::Down(true, true));
        let ns = held_ns(1000000000, 1449000000);
        let up = step(down.next, Event::Up(ns));
        runtime_assert(matches!(up.action, Action::Stop));
    }
    /// pdd_refute: a full batch cannot stop before the latest published window.
    #[cfg(pdd_refute = "stale_batch")]
    #[test]
    fn stale_batch() {
        let start = read_index(5, 66);
        runtime_assert(start + 25 < 65);
    }
    /// pdd_refute: a burst cannot overwrite an already settled bar.
    #[cfg(pdd_refute = "wave_overwrite")]
    #[test]
    fn wave_overwrite() {
        let start = wave_start(5, 6, true);
        runtime_assert(start < 21);
    }
    /// pdd_refute: a repeated callback cannot obtain a second payload.
    #[cfg(pdd_refute = "second_claim")]
    #[test]
    fn second_claim() {
        let mut slot = Some((1u64, 42u64));
        let first = claim(&mut slot, 1);
        runtime_assert(first.is_some());
        let repeated = claim(&mut slot, 1);
        runtime_assert(repeated.is_some());
    }
    /// pdd_refute: a previous generation cannot remove a replacement panel.
    #[cfg(pdd_refute = "stale_hide")]
    #[test]
    fn stale_hide() {
        let hide = owns_overlay(1, 2, 1, 1);
        runtime_assert(hide);
    }
    /// pdd_refute: a late frame cannot deliver twice.
    #[cfg(pdd_refute = "second_impact")]
    #[test]
    fn second_impact() {
        let r = impact(200000,78000,true);
        runtime_assert(r);
    }
    }
}
