use sotto::core::*;

#[test]
fn release_edges_and_permission() {
    for authorized in [true, false] {
        for ms in [449, 450, 451] {
            let down = step(initial(), Event::Down(true, authorized));
            assert_eq!(down.action, if authorized { Action::Begin } else { Action::Ask });
            let dup = step(down.next, Event::Down(true, true));
            assert_eq!(dup.action, Action::None);
            let pressed = u64::MAX - 500_000_000;
            let up = step(dup.next, Event::Up(held_ns(pressed, pressed + ms * 1_000_000)));
            assert_eq!(up.action, if ms >= 450 && authorized { Action::Stop } else { Action::None });
            let mut next = up.next;
            if !authorized {
                let permission = step(next, Event::Permission(1, true));
                assert_eq!(permission.action, if ms >= 450 { Action::BeginAndStop } else { Action::Begin });
                next = permission.next;
            }
            if ms < 450 {
                let toggle = step(next, Event::Down(true, true));
                assert_eq!(toggle.action, Action::Stop);
                next = toggle.next;
            }
            assert_eq!(next.phase, Phase::Idle);
            assert_eq!(step(next, Event::Permission(1, true)).action, Action::None);
        }
    }
}

#[test]
fn reversed_timestamp_never_stops_a_recording() {
    let down = step(initial(), Event::Down(true, true));
    let up = step(down.next, Event::Up(held_ns(500_000_000, 1)));
    assert_eq!(up.action, Action::None);
    assert_eq!(up.next.phase, Phase::Recording);
}

#[test]
fn newest_window_survives_a_stalled_consumer() {
    for write in [1, 26, 27, 64, 65, 1024, u64::MAX] {
        for read in [0, write / 2, write - 1, write] {
            let first = read_index(read, write);
            assert_eq!(write - first, (write - read).min(26));
            let slots: Vec<_> = (first..write).map(slot).collect();
            if read < write {
                assert_eq!(slots.last(), Some(&slot(write - 1)));
                for (i, index) in slots.iter().enumerate() {
                    assert!(*index < 64 && !slots[..i].contains(index));
                }
            }
        }
    }
}

#[test]
fn route_loss_or_escape_cannot_stop_a_later_take() {
    for (event, action) in [(Event::Escape, Action::Cancel), (Event::Interrupt(1), Action::Stop)] {
        let first = step(initial(), Event::Down(true,true));
        let closed = step(first.next,event);
        assert_eq!(closed.action,action);
        let up = step(closed.next,Event::Up(600_000_000));
        let second = step(up.next,Event::Down(true,true));
        assert_eq!(second.next.id,2);
        for stale in [Event::Interrupt(1),Event::Permission(1,false),Event::Failed(1)] {
            let r = step(second.next,stale);
            assert_eq!(r.action,Action::None);
            assert_eq!(r.next.phase,Phase::Recording);
        }
    }
}

#[test]
fn duration_and_audio_survival() {
    for bytes in [None, Some(8191), Some(8192), Some(8193)] {
        let short = if bytes == Some(8191) { Disposition::Discard } else { Disposition::Salvage };
        for ms in [49,50,51,249,250,251] {
            let ns = ms * 1_000_000;
            assert_eq!(finish(true,false,ns,bytes), if ms > 50 { Disposition::History } else { short });
            assert_eq!(finish(false,false,ns,bytes), if ms >= 250 { Disposition::Deliver } else { short });
            assert_eq!(finish(false,true,ns,bytes),short);
        }
    }
}

#[test]
fn delayed_flights_choose_one_authorized_paste() {
    for instant in [false,true] {
        let mut posted = usize::from(enqueue(instant,false));
        let mut fired = false;
        for frame in [0,77_999,420_000,500_000] {
            if impact(frame,78_000,fired) { fired = true; posted += usize::from(enqueue(instant,true)); }
        }
        assert_eq!(posted,1);
    }
    assert!(!post(false,true,true));
    assert!(!post(true,false,true));
    assert!(!post(true,true,false));
}

#[test]
fn pending_release_survives_duplicate_edges_and_late_permission() {
    let first = step(initial(), Event::Down(true, false));
    let released = step(first.next, Event::Up(450_000_000));
    assert_eq!(released.next.phase, Phase::Released);
    for event in [Event::Up(0), Event::Down(true, true), Event::Interrupt(1)] {
        let ignored = step(released.next, event);
        assert_eq!(ignored.action, Action::None);
        assert_eq!(ignored.next.phase, Phase::Released);
        assert!(!ignored.next.pressed);
    }
    let denied = step(released.next, Event::Permission(1, false));
    assert_eq!(denied.action, Action::Denied);
    let second = step(denied.next, Event::Down(true, false));
    assert_eq!(second.action, Action::Ask);
    let stale = step(second.next, Event::Permission(1, true));
    assert_eq!(stale.action, Action::None);
    assert_eq!(stale.next.phase, Phase::Arming);
    let granted = step(stale.next, Event::Permission(2, true));
    assert_eq!(granted.action, Action::Begin);
    let late = step(granted.next, Event::Permission(2, false));
    assert_eq!(late.action, Action::None);
    assert_eq!(late.next.phase, Phase::Recording);
    let interrupted = step(late.next, Event::Interrupt(2));
    assert_eq!(interrupted.action, Action::Stop);
    assert_eq!(step(interrupted.next, Event::Interrupt(2)).action, Action::None);
    assert_eq!(finish(false, true, 900_000_000, Some(8192)), Disposition::Salvage);
}

#[test]
fn stale_completion_cannot_consume_a_retry() {
    let mut pending = Some((1, Err::<String, _>("recognition failed")));
    assert_eq!(claim(&mut pending, 1), Some(Err("recognition failed")));
    assert!(claim(&mut pending, 1).is_none());
    pending = Some((u64::MAX, Ok(String::from("retry transcript"))));
    assert!(claim(&mut pending, 1).is_none());
    assert_eq!(claim(&mut pending, u64::MAX).unwrap().unwrap(), "retry transcript");
    assert!(claim(&mut pending, u64::MAX).is_none());
}

#[test]
fn reverse_impacts_and_stale_dispatch_leave_the_right_payload() {
    let mut a = Some((1, String::from("first")));
    let mut b = Some((2, String::from("second")));
    assert!(claim(&mut a, 2).is_none());
    let mut front = Some((2, claim(&mut b, 2).unwrap()));
    let mut next = Some((1, claim(&mut a, 1).unwrap()));
    assert!(claim(&mut b, 2).is_none());
    assert!(claim(&mut a, 1).is_none());
    assert!(claim(&mut front, 1).is_none());
    assert_eq!(claim(&mut front, 2).unwrap(), "second");
    assert!(claim(&mut next, 2).is_none());
    assert_eq!(claim(&mut next, 1).unwrap(), "first");
    assert!(claim(&mut next, 1).is_none());
}

#[test]
fn delayed_hide_requires_the_same_take_and_generation() {
    assert!(!owns_overlay(2, 2, 1, 1));
    assert!(!owns_overlay(2, 2, 1, 2));
    assert!(!owns_overlay(2, 2, 2, 1));
    assert!(owns_overlay(2, 2, 2, 2));
}
