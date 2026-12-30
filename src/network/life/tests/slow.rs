//! Left out of the fast tests, for they take seconds each.

use super::*;

#[test]
fn the_end_of_the_app_does_not_wait_for_a_start_that_hangs() {
    let dir = tempdir().unwrap();
    let (start, has_begun, go_on) = held_start();
    let mut rig = Rig::starting(dir.path(), start);
    rig.run([&code()]);
    has_begun.recv_timeout(PATIENCE).unwrap();
    let before = Instant::now();
    assert!(!rig.control.stop(), "said that the node ended in time");
    assert!(!rig.control.stop(), "said that it ended in time on the second look");
    let took = before.elapsed();
    assert!(took >= Duration::from_millis(4900), "{took:?}: it did not wait");
    assert!(took < Duration::from_millis(5900), "{took:?}");
    assert!(!is_free(dir.path()));
    // When it goes on after all, it ends in good order.
    drop(go_on);
    rig.wait_stopped();
}

#[test]
fn the_end_of_the_app_is_not_well_when_a_node_was_late() {
    let dir = tempdir().unwrap();
    let mut rig = Rig::new(dir.path());
    let x = code();
    rig.run([&x]);
    rig.wait_networks([&x]);
    let (_, node) = rig.nodes.recv().unwrap();
    let (asked, let_go) = hang(&node);
    rig.run([]);
    let free = rig.wait_for("the end", PATIENCE, |seen| match seen {
        Seen::Stopped { free } => Some(*free),
        _ => None,
    });
    assert!(!free, "another copy could use the identity beside the node that hangs");
    assert!(!rig.control.stop(), "said that the node ended in time");
    drop(let_go);
    drop(asked);
}

#[test]
fn a_node_that_hangs_keeps_the_folder_until_it_is_over() {
    let dir = tempdir().unwrap();
    let mut rig = Rig::new(dir.path());
    let x = code();
    rig.run([&x]);
    rig.wait_networks([&x]);
    let (_, node) = rig.nodes.recv().unwrap();
    let (asked, let_go) = hang(&node);
    rig.run([]);
    let free = rig.wait_for("the end", PATIENCE, |seen| match seen {
        Seen::Stopped { free } => Some(*free),
        _ => None,
    });
    assert!(!free, "another copy could use the identity beside the node that hangs");
    rig.run([&x]);
    rig.wait_failed_behind_a_late_one();
    // It was late, and no more.
    drop(let_go);
    drop(asked);
    let deadline = Instant::now() + PATIENCE;
    while block_on(node.open(PeerId::random(), Need::Any)).unwrap_err() != OpenError::Stopped {
        assert!(Instant::now() < deadline, "the node does not end");
    }
    assert!(!is_free(dir.path()), "the folder is given free by an order");
    rig.run([&x]);
    rig.wait_networks([&x]);
    assert_eq!(
        rig.take_log(),
        ["Linked", "Started", "Unlinked", "Stopped", "Failed", "Linked", "Started"]
    );
}

#[test]
fn the_end_of_the_app_does_not_give_the_folder_of_a_node_that_hangs_free() {
    let dir = tempdir().unwrap();
    let mut rig = Rig::new(dir.path());
    let x = code();
    rig.run([&x]);
    rig.wait_networks([&x]);
    let (_, node) = rig.nodes.recv().unwrap();
    let (_asked, let_go) = hang(&node);
    rig.control.stop();
    rig.wait_for("the end", PATIENCE, |seen| matches!(seen, Seen::Stopped { .. }).then_some(()));
    let deadline = Instant::now() + PATIENCE;
    while !rig.control.shared.lock().ended {
        assert!(Instant::now() < deadline, "the thread does not end");
        thread::sleep(Duration::from_millis(10));
    }
    assert!(!is_free(dir.path()));
    drop(let_go);
}
