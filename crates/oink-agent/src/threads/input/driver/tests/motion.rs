use super::*;
use crate::api::EventFrequency;
use oink_foundation::input::{KeyCode, MouseButton, ScrollPhase, SourceKind};

fn motion(seq: u64, dx: f64, dy: f64) -> Message {
    Message::Input(InputMsg::Motion { seq, dx, dy })
}

fn heartbeat(driver: &Driver) -> Vec<Vec<u8>> {
    let (stream, _) = driver.pairs[&peer()].outbound.as_ref().unwrap();
    oink_network::link::testing::heartbeat_messages(stream)
}

#[test]
fn local_motion_reuses_heartbeat_but_still_detects_writer_loss() {
    use oink_foundation::input::InputEvent;
    let backend = Arc::new(oink_test_support::input::FakeInput::new());
    backend.set_touchpad_contacts(Some(5));
    let mut h = Harness::with_backend(backend);
    h.driver.command(InputCommand::LocalDisplays(vec![fixture_display()]));
    let (reader, _datagrams) = h.outbound(1);
    let (writer, _motion) = h.inbound(1);
    opening(&writer, &remote(), true);
    h.attach();
    h.driver.command(InputCommand::ReturnPointerHome);
    let mut event = CapturedEvent {
        physical: true,
        event: InputEvent::PointerDelta { dx: 1., dy: 0. },
        source: SourceKind::Mouse,
        time_us: 0,
        cursor: Some(fixture_display().bounds.center()),
    };
    h.driver.event(&event); // First activity can itself produce a reliable record.
    let initial = heartbeat(&h.driver);
    assert!(!initial.is_empty());
    let before = h.driver.heartbeat_refreshes;
    for i in 0..64 {
        event.event = if i % 2 == 0 {
            InputEvent::PointerDelta { dx: 1., dy: 0. }
        } else {
            InputEvent::RawPointerDelta { dx: 1., dy: 0. }
        };
        assert_eq!(h.driver.event(&event), Disposition::Pass);
    }
    // Allow for a periodic activity record without relying on wall-clock timing.
    assert!(h.driver.heartbeat_refreshes - before < 64);
    assert_eq!(heartbeat(&h.driver), initial);
    h.driver.refresh_heartbeat(peer());
    assert_eq!(heartbeat(&h.driver), initial, "full rebuild must be byte-identical");

    drop(reader);
    h.driver.event(&event);
    assert!(h.driver.pairs[&peer()].outbound.is_none());
}

#[test]
fn handoff_and_key_edges_publish_current_heartbeat_after_reliable_posts() {
    use oink_foundation::input::InputEvent;
    let mut h = Harness::new();
    h.driver.command(InputCommand::LocalDisplays(vec![fixture_display()]));
    let (_reader, _datagrams) = h.outbound(1);
    let (writer, _motion) = h.inbound(1);
    opening(&writer, &remote(), true);
    h.attach();
    h.driver.command(InputCommand::MovePointerTo(peer()));
    assert_eq!(h.driver.adapter.router().focus().holder, peer());
    let code = KeyCode::keyboard(4);
    for pressed in [true, false] {
        h.driver.event(&CapturedEvent {
            physical: true,
            event: InputEvent::Key { code, pressed },
            source: SourceKind::Keyboard,
            time_us: 0,
            cursor: None,
        });
        let current = heartbeat(&h.driver);
        assert!(current.iter().any(|frame| matches!(decode(frame),
            Ok(Message::Input(InputMsg::HeldSync { keys, .. })) if keys.contains(&code) == pressed)));
        h.driver.refresh_heartbeat(peer());
        assert_eq!(heartbeat(&h.driver), current);
    }
}

#[test]
fn first_crossing_motion_has_one_budget_deadline_while_focus_is_unpaced() {
    let mut h = Harness::new();
    let (mut read, _) = h.outbound(1);
    drain(&mut read);
    let now = h.driver.now;
    h.driver.budget.reset(EventFrequency::Hz125, now);
    h.driver.budget.consume(now);
    h.driver.budget.consume(now);
    let focus = Message::Control(ControlMsg::FocusEnter {
        epoch: 37,
        display: "screen".into(),
        pos: oink_foundation::Point::new(5., 5.),
        scope: Some(oink_routing::control::FocusScope {
            members: vec![(h.driver.local, h.driver.adapter.routing_session()), (peer(), [2; 16])],
        }),
        pointer_source: Some(h.driver.local),
    });
    h.driver.send(peer(), focus.clone());
    assert_eq!(drain(&mut read), vec![focus]);
    h.driver.now = now + Duration::from_millis(1);
    h.driver.send(peer(), motion(7, 1., 2.));
    assert_eq!(
        h.driver.motion.as_ref().unwrap().crossing.unwrap().0,
        TimingToken { epoch: 37, sequence: 7 }
    );
    h.driver.now = now + Duration::from_millis(7);
    h.driver.send(peer(), motion(8, 3., 4.));
    assert!(drain(&mut read).is_empty());
    assert_eq!(h.driver.input_deadline(), Some(now + Duration::from_millis(8)));
    h.driver.poll(now + Duration::from_millis(8));
    assert_eq!(drain(&mut read), vec![motion(8, 4., 6.)]);
    assert!(h.driver.motion.is_none());
}

#[test]
fn default_budget_is_unlimited_and_explicit_hz125_coalesces_at_eight_ms() {
    let mut h = Harness::new();
    let (mut read, _datagrams) = h.outbound(1);
    drain(&mut read); // Opening records are not motion.
    let now = h.driver.now;
    assert_eq!(h.driver.budget.frequency(), EventFrequency::Unlimited);
    h.driver.budget.reset(EventFrequency::Hz125, now);
    for seq in 0..2 {
        h.driver.send(peer(), motion(seq, 1., -2.));
    }
    assert_eq!(drain(&mut read), vec![motion(0, 1., -2.), motion(1, 1., -2.)]);
    h.driver.now = now + Duration::from_millis(1);
    h.driver.send(peer(), motion(2, 3., -4.));
    h.driver.now = now + Duration::from_millis(7);
    h.driver.send(peer(), motion(3, -1., 1.));
    assert!(drain(&mut read).is_empty());
    assert_eq!(h.driver.input_deadline(), Some(now + Duration::from_millis(8)));
    h.driver.poll(now + Duration::from_millis(8));
    assert_eq!(drain(&mut read), vec![motion(3, 2., -3.)]);
    assert!(h.driver.motion.is_none());
}

#[test]
fn remote_motion_preserves_heartbeat_without_rebuilding_snapshot() {
    use oink_foundation::input::InputEvent;
    let mut h = Harness::new();
    h.driver.command(InputCommand::LocalDisplays(vec![fixture_display()]));
    let (mut read, _datagrams) = h.outbound(1);
    let (writer, _motion) = h.inbound(1);
    opening(&writer, &remote(), true);
    h.attach();
    h.driver.command(InputCommand::MovePointerTo(peer()));
    assert_eq!(h.driver.adapter.router().focus().holder, peer());
    // First activity can emit a reliable UserActivity control record.
    h.driver.event(&CapturedEvent {
        physical: true,
        event: InputEvent::PointerDelta { dx: 2., dy: -1. },
        source: SourceKind::Mouse,
        time_us: 0,
        cursor: None,
    });
    drain(&mut read);
    let initial = heartbeat(&h.driver);
    assert!(!initial.is_empty());
    let before = h.driver.heartbeat_refreshes;
    for _ in 0..32 {
        h.driver.event(&CapturedEvent {
            physical: true,
            event: InputEvent::PointerDelta { dx: 2., dy: -1. },
            source: SourceKind::Mouse,
            time_us: 0,
            cursor: None,
        });
    }
    assert_eq!(h.driver.heartbeat_refreshes, before);
    assert_eq!(heartbeat(&h.driver), initial);
    assert_eq!(drain(&mut read).len(), 32);
}

#[test]
fn pending_motion_precedes_buttons_keys_scroll_and_focus_handoff_without_waiting() {
    let barriers = [
        Message::Input(InputMsg::Button {
            button: MouseButton::Left,
            pressed: true,
        }),
        Message::Input(InputMsg::Key {
            code: KeyCode::keyboard(4),
            pressed: true,
        }),
        Message::Input(InputMsg::Scroll {
            source: SourceKind::Mouse,
            dx: 0.,
            dy: 1.,
            unit: oink_routing::input::ScrollAmount::Lines,
            phase: ScrollPhase::None,
            wheel_steps: None,
            inverted: None,
        }),
        Message::Control(ControlMsg::FocusEnter {
            epoch: 2,
            display: "remote".into(),
            pos: oink_foundation::Point::new(0., 0.),
            scope: Some(oink_routing::control::FocusScope {
                members: vec![(DeviceId([1; 32]), [1; 16]), (peer(), [2; 16])],
            }),
            pointer_source: None,
        }),
        Message::Control(ControlMsg::MovePointerEnter {
            epoch: 2,
            display: "remote".into(),
            pos: oink_foundation::Point::new(0., 0.),
            scope: Some(oink_routing::control::FocusScope {
                members: vec![(DeviceId([1; 32]), [1; 16]), (peer(), [2; 16])],
            }),
            pointer_source: None,
        }),
    ];
    for barrier in barriers {
        let mut h = Harness::new();
        let (mut read, _datagrams) = h.outbound(1);
        drain(&mut read);
        h.driver.budget.reset(EventFrequency::Hz125, h.driver.now);
        for seq in 0..4 {
            h.driver.send(peer(), motion(seq, 1., -2.));
        }
        assert_eq!(drain(&mut read).len(), 2);
        assert!(h.driver.motion.is_some());
        h.driver.send(peer(), barrier.clone());
        assert_eq!(drain(&mut read), vec![motion(3, 2., -4.), barrier]);
        assert!(h.driver.motion.is_none());
    }
}

#[test]
fn explicit_unlimited_sends_every_move_and_switching_flushes_the_old_tail() {
    let mut h = Harness::new();
    let (mut read, _datagrams) = h.outbound(1);
    drain(&mut read);
    h.driver.budget.reset(EventFrequency::Hz125, h.driver.now);
    for seq in 0..4 {
        h.driver.send(peer(), motion(seq, 1., 2.));
    }
    assert_eq!(drain(&mut read).len(), 2);
    h.driver
        .command(InputCommand::EventFrequency(EventFrequency::Unlimited));
    assert_eq!(drain(&mut read), vec![motion(3, 2., 4.)]);
    let expected: Vec<_> = (4..24).map(|seq| motion(seq, 1., 2.)).collect();
    for message in &expected {
        h.driver.send(peer(), message.clone());
    }
    assert_eq!(drain(&mut read), expected);
    assert!(h.driver.motion.is_none());
    assert!(h.driver.input_deadline().is_none());
}

#[test]
fn contact_frames_are_reliable_and_unpaced_at_both_motion_settings() {
    for frequency in [EventFrequency::Hz125, EventFrequency::Unlimited] {
        let mut h = Harness::new();
        let (mut read, _) = h.outbound(1);
        drain(&mut read);
        h.driver.budget.reset(frequency, h.driver.now);
        let messages: Vec<_> = (0..80)
            .map(|time_us| {
                use oink_foundation::contacts as c;
                let mut frame = c::Frame {
                    device: 1,
                    time_us,
                    surface: c::Surface {
                        width: 6000,
                        height: 4000,
                    },
                    phase: if time_us == 0 { c::Phase::Begin } else { c::Phase::Move },
                    len: 1,
                    ..Default::default()
                };
                frame.changes[0] = c::Change {
                    contact: c::Contact {
                        id: 1,
                        x: 1000 + time_us as i32,
                        y: 2000,
                    },
                    phase: frame.phase,
                };
                Message::Input(InputMsg::TouchpadContacts(frame))
            })
            .collect();
        for msg in &messages {
            h.driver.send(peer(), msg.clone());
        }
        assert_eq!(drain(&mut read), messages);
        assert!(h.driver.motion.is_none());
    }
}

#[test]
fn motion_datagram_uses_i1_for_sweeps_and_flushes_i0_barrier_before_clicks_and_tail() {
    let mut h = Harness::new();
    let (mut read, datagrams) = h.outbound(1);
    let mut caps: Vec<String> = fixture_admission(peer(), LinkId(1))
        .agreement
        .enabled()
        .map(str::to_owned)
        .collect();
    caps.push("oink.input.motion-datagram/1".to_owned());
    let admission = wire::PeerAdmission {
        boot: fixture_boot(peer()),
        link: LinkId(1),
        agreement: Arc::new(oink_protocol::v1::admission::Agreement::new(caps).unwrap()),
    };
    h.driver.command(InputCommand::PeerAdmission(admission.clone()));
    drain(&mut read);

    // Continuous desktop motion rides over I1 datagrams, not reliable I0.
    h.driver.send(peer(), motion(1, 10., -4.));
    h.driver.send(peer(), motion(2, 5., 2.));
    assert!(drain(&mut read).is_empty(), "sweeps should not emit reliable I0");
    let mut sent_dgrams = Vec::new();
    while let Ok(Some(bytes)) = datagrams.take() {
        let Ok(wire::Decoded::Packet(packet)) = wire::decode(&bytes, &admission, true) else {
            panic!("expected datagram packet");
        };
        sent_dgrams.push(packet);
    }
    assert_eq!(
        sent_dgrams,
        vec![
            Message::Input(InputMsg::MotionDatagram {
                epoch: 1,
                generation: 1,
                seq: 1,
                x: 10.,
                y: -4.,
            }),
            Message::Input(InputMsg::MotionDatagram {
                epoch: 1,
                generation: 1,
                seq: 2,
                x: 15.,
                y: -2.,
            }),
        ]
    );

    // An ordering barrier (click) flushes the final cumulative total on reliable I0 first.
    let click = Message::Input(InputMsg::Button {
        button: MouseButton::Left,
        pressed: true,
    });
    h.driver.send(peer(), click.clone());
    let mut reliable = Vec::new();
    while let Ok(Some(bytes)) = read.take() {
        let Ok(wire::Decoded::Packet(packet)) = wire::decode(&bytes, &admission, false) else {
            panic!("expected reliable packet");
        };
        reliable.push(packet);
    }
    assert_eq!(
        reliable,
        vec![
            Message::Input(InputMsg::MotionDatagram {
                epoch: 1,
                generation: 1,
                seq: 3,
                x: 15.,
                y: -2.,
            }),
            click,
        ]
    );

    // Subsequent motion starts generation 2; 15ms idle tail flushes I0 for hover accuracy.
    h.driver.send(peer(), motion(3, 3., 7.));
    assert!(datagrams.take().unwrap().is_some());
    assert!(read.take().unwrap().is_none());
    let now = h.driver.now;
    h.driver.poll(now + Duration::from_millis(16));
    let tail_bytes = read.take().unwrap().expect("15ms tail I0 barrier");
    let Ok(wire::Decoded::Packet(tail)) = wire::decode(&tail_bytes, &admission, false) else {
        panic!("expected tail barrier");
    };
    assert_eq!(
        tail,
        Message::Input(InputMsg::MotionDatagram {
            epoch: 1,
            generation: 2,
            seq: 2,
            x: 3.,
            y: 7.,
        })
    );
}

#[test]
fn rx_motion_datagram_heals_packet_loss_discards_reordering_and_respects_generation_barriers() {
    let mut rx = RxMotionDatagram::default();
    // Normal first packet.
    assert_eq!(rx.accept(1, 1, 1, 10., 5., true), Some((1, 10., 5.)));
    // Packet #2 (15, 7) is lost; packet #3 (22, 9) arrives and heals the full delta (12, 4).
    assert_eq!(rx.accept(1, 1, 3, 22., 9., true), Some((3, 12., 4.)));
    // Late out-of-order packet #2 is discarded (no rewind or double-apply).
    assert_eq!(rx.accept(1, 1, 2, 15., 7., true), None);
    // An early Gen 2 datagram arriving before Gen 1's I0 barrier must NOT jump ahead of Gen 1's click.
    assert_eq!(rx.accept(1, 2, 1, 5., 0., true), None);
    // Gen 1 reliable I0 barrier arrives with missing tail (25, 10) -> applies exact residual (3, 1) and closes Gen 1.
    assert_eq!(rx.accept(1, 1, 4, 25., 10., false), Some((4, 3., 1.)));
    // Late Gen 1 datagram arriving after Gen 1 closed is discarded.
    assert_eq!(rx.accept(1, 1, 5, 30., 10., true), None);
    // Gen 2 datagram #2 arrives carrying full cumulative sum (9, -2) -> recovers Gen 2 #1 automatically.
    assert_eq!(rx.accept(1, 2, 2, 9., -2., true), Some((2, 9., -2.)));
    // Gen 2 reliable I0 barrier with no lost tail -> zero residual no-op, advances to Gen 3.
    assert_eq!(rx.accept(1, 2, 3, 9., -2., false), None);
    assert_eq!(rx.accept(1, 3, 1, 1., 1., true), Some((1, 1., 1.)));
}
