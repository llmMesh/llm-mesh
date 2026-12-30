//! Two copies of the app on one file, in every order of the things that can happen to a network.

use super::*;
use crate::core::network::Networks;

/// This copy begins with `A` and `B`, like the file. All steps but the first three are about `B`.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Step {
    /// The other copy adds `C` or takes it out. A save here is refused from then on.
    OtherChange,
    /// The node runs, so that no other copy has it.
    Started,
    /// Another copy has the node, and somebody presses *Retry*.
    Retry,
    Join,
    Leave,
    OtherJoin,
    OtherLeave,
}

const STEPS: [Step; 7] = [
    Step::OtherChange,
    Step::Started,
    Step::Retry,
    Step::Join,
    Step::Leave,
    Step::OtherJoin,
    Step::OtherLeave,
];

/// Every order of up to so many steps is gone through. `ORDERS_LENGTH` in the environment says
/// otherwise.
const LENGTH: u32 = 4;

struct Copies {
    here: Networks,
    path: PathBuf,
    now: Instant,
    a: Saved,
    b: Saved,
    c: Saved,
    /// Who did the last thing to `B`, and whether it is to be there for it.
    expected: bool,
    /// `B` was left here, and the file was neither written nor read without it since.
    owes_leave: bool,
    /// `B` was read from the file or written to it since it was joined here.
    was_in_file: bool,
    /// The other copy has added `C` and not taken it out since. Kept here, for the file is without
    /// it too if a save wiped it.
    has_c: bool,
}

impl Copies {
    fn new(dir: &Path, [a, b, c]: [Saved; 3]) -> Self {
        let path = dir.join("networks.json");
        write(&path, &[&a, &b]);
        let node = Arc::new(FakeNode::default());
        let mut here =
            Networks::new(path.clone(), node, MembersCell::default(), false, "Me", true);
        here.turn_on();
        let now = Instant::now();
        let (expected, owes_leave, was_in_file) = (true, false, true);
        Self { here, path, now, a, b, c, expected, owes_leave, was_in_file, has_c: false }
    }

    fn is_here(&self, network: &Saved) -> bool {
        self.here.view(true, self.now).networks.iter().any(|one| one.id == id(network))
    }

    fn is_in_file(&self, network: &Saved) -> bool {
        saved_networks(&self.path).networks.iter().any(|one| id(one) == id(network))
    }

    fn is_saved(&self) -> bool {
        self.here.notices().next().is_none()
    }

    /// The other copy adds the network to the file, or takes it out.
    fn toggle(&self, network: &Saved) {
        let mut file = saved_networks(&self.path);
        let before = file.networks.len();
        file.networks.retain(|one| id(one) != id(network));
        if file.networks.len() == before {
            file.networks.push(network.clone());
        }
        file.save_to(&self.path).unwrap();
    }

    /// Whether there was anything to do. If not, the order is the same as a shorter one.
    fn take(&mut self, step: Step) -> bool {
        let (is_here, is_in_file) = (self.is_here(&self.b), self.is_in_file(&self.b));
        let mut reads = false;
        match step {
            Step::OtherChange => {
                self.toggle(&self.c);
                self.has_c = !self.has_c;
                return true;
            }
            Step::OtherJoin if !is_in_file => {
                self.toggle(&self.b);
                // Nobody can tell this one from the one that was left here.
                self.expected = !self.owes_leave;
                return true;
            }
            Step::OtherLeave if is_in_file => {
                self.toggle(&self.b);
                self.expected = is_here && !self.was_in_file;
                return true;
            }
            Step::OtherJoin | Step::OtherLeave => return false,
            Step::Join if !is_here => {
                let code = self.b.code.to_string();
                self.here.join(&Hidden::new("B"), &Hidden::new(code));
                (self.expected, self.owes_leave, self.was_in_file) = (true, false, false);
            }
            Step::Leave if is_here => {
                self.here.leave(id(&self.b), self.now);
                (self.expected, self.owes_leave) = (false, true);
            }
            Step::Join | Step::Leave => return false,
            Step::Started => {
                reads = !self.is_saved();
                self.here.node_said(NodeNews::Started { peer: me() }, self.now);
            }
            Step::Retry => {
                reads = true;
                self.here.node_said(NodeNews::Failed(NodeProblem::InUse), self.now);
                self.here.retry(self.now);
            }
        }
        self.owes_leave &= !(self.is_saved() || reads && !is_in_file);
        let is_known = self.is_saved() || reads;
        self.was_in_file |= is_known && self.is_here(&self.b) && self.is_in_file(&self.b);
        true
    }

    fn assert_last_word(mut self, steps: &[Step]) {
        self.take(Step::Retry);
        self.take(Step::Started);
        assert!(self.is_saved(), "{steps:?}");
        let expected = [(&self.a, true), (&self.b, self.expected), (&self.c, self.has_c)];
        for (network, expected) in expected {
            let found = [self.is_here(network), self.is_in_file(network)];
            assert_eq!(found, [expected; 2], "{} after {steps:?}", network.name);
        }
    }
}

/// Left out of the fast tests, for they take seconds each.
mod slow {
    use super::*;

    /// Whoever did the last thing to a network has it as it was wanted there, and no code is lost.
    #[test]
    fn the_last_word_on_a_network_counts_in_every_order() {
        let longest =
            std::env::var("ORDERS_LENGTH").map_or(LENGTH, |length| length.parse().unwrap());
        let networks = ["A", "B", "C"].map(network);
        // At once, by their first step: each save waits for the disk.
        std::thread::scope(|scope| {
            for first in STEPS {
                let networks = networks.clone();
                scope.spawn(move || go_through(first, longest, networks));
            }
        });
    }
}

/// All orders of up to `longest` steps that begin with `first`.
fn go_through(first: Step, longest: u32, networks: [Saved; 3]) {
    let dir = tempfile::tempdir().unwrap();
    for others in 0..longest {
        for number in 0..STEPS.len().pow(others) {
            let step = |at| STEPS[number / STEPS.len().pow(at) % STEPS.len()];
            let steps: Vec<_> = [first].into_iter().chain((0..others).map(step)).collect();
            let mut copies = Copies::new(dir.path(), networks.clone());
            if steps.iter().all(|step| copies.take(*step)) {
                copies.assert_last_word(&steps);
            }
        }
    }
}
