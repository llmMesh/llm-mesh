//! The networks this machine is in, as the core keeps them: what is in their file, how their node
//! is doing, and what is said of both. The disk and the node are reached through what it is given.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use mesh_net::{
    InviteCode, InviteError, MemberState, NetworkId, NetworkStatus, PeerId, Phase, Status, Way,
};

use super::machines::Machines;
use super::state::{
    Invitation, JoinError, MOST_NETWORKS, MachineName, NetworkName, NetworkView, NodeState, Notice,
};
use crate::network::file::{Loaded, NetworksFile, Saved, Store};
use crate::network::invitation::{Hidden, network_name, split, text, way_text};
use crate::network::life::{Membership, NodeControl, NodeNews, NodeProblem};
use crate::network::names_file;
use crate::private_file::Known;
use crate::proxy::{MembersCell, PeerNews};

pub struct Networks {
    store: Store,
    /// The file with the last names of friends, and the minute it waits.
    names: names_file::Names,
    control: Arc<dyn NodeControl>,
    /// Whom the proxy may ask, and whom it hears.
    members: MembersCell,
    /// In the order of the list.
    joined: Vec<Joined>,
    /// `None` only if there is none.
    chosen: Option<NetworkId>,
    /// Whose invitation is open.
    invited: Option<NetworkId>,
    join_error: Option<JoinError>,
    /// The first run is over. Until then nothing here is used.
    is_on: bool,
    /// The node has started and holds the settings folder, until another copy is said to have it.
    holds_folder: bool,
    port_mapping: bool,
    node: Node,
    machines: Machines,
    /// The networks are not in their file as they are here.
    not_saved: bool,
    /// The networks that were left here and that the file may still have: it was not written since,
    /// nor read without them. A file that is missing or cannot be used does not count as read. None
    /// of them is joined.
    left: HashSet<NetworkId>,
    /// Where an unusable file was moved to.
    set_aside: Option<PathBuf>,
}

struct Joined {
    id: NetworkId,
    saved: Saved,
    /// By the invitation that it was joined with. In no file: if the two have met by the next start, the
    /// node remembers the inviter by itself.
    inviter: Option<Inviter>,
    /// This copy of the app has read it from the file or written it there, since it was joined and
    /// since there last was no usable file. If the file is without it then, another copy has taken
    /// it out. The code of any other is nowhere else.
    in_file: bool,
}

/// Who has invited this machine to a network, for as long as no node has learned more of that one than
/// the invitation says.
#[derive(Clone)]
struct Inviter {
    way: Way,
    /// Whether a node has had it in its list yet.
    was_listed: bool,
}

impl Inviter {
    /// Takes in how its network is now. Returns whether the next node is to have no word of it: this one
    /// has met it, and remembers it, or knows that it is no member, or no longer.
    fn is_done(&mut self, network: &NetworkStatus) -> bool {
        let id = self.way.peer_id();
        match network.members.iter().find(|member| member.peer_id == id) {
            Some(member) => {
                self.was_listed = true;
                matches!(member.state, MemberState::Verified | MemberState::Rejected(_))
            }
            None => self.was_listed,
        }
    }
}

/// The node, by what it has said.
enum Node {
    /// There is none, and none was asked for.
    Off,
    /// It was asked for.
    Starting,
    Running(Running),
    Failed(NodeProblem),
}

struct Running {
    /// This machine.
    me: PeerId,
    phase: Phase,
    /// The networks whose members were looked for at least once.
    looked_up: HashSet<NetworkId>,
    /// Where it is, for whoever is invited.
    way: Option<Way>,
}

impl Networks {
    /// Reads the file. Nothing is run before [`Self::turn_on`]; `is_on` says that this comes at
    /// once, for there is no first run.
    pub fn new(
        path: PathBuf,
        control: Arc<dyn NodeControl>,
        members: MembersCell,
        port_mapping: bool,
        own_name: &str,
        is_on: bool,
    ) -> Self {
        let names_path = path.with_file_name(names_file::FILE);
        let (store, loaded) = Store::open(path);
        let (names, mut loaded_names) = names_file::Names::open(names_path);
        let mut machines = Machines::default();
        machines.set_own_name(own_name);
        let mut networks = Self {
            store,
            names,
            control,
            members,
            joined: Vec::new(),
            chosen: None,
            invited: None,
            join_error: None,
            is_on,
            holds_folder: false,
            port_mapping,
            node: Node::Off,
            machines,
            not_saved: false,
            left: HashSet::new(),
            set_aside: None,
        };
        networks.take_in(loaded);
        loaded_names.keep_only(|id| networks.is_joined(id));
        networks.machines.set_names(loaded_names);
        if is_on && !networks.joined.is_empty() {
            networks.node = Node::Starting;
        }
        networks
    }

    /// For once the first run is over. Runs the node if there is a network. If the file says that there is
    /// none that is an order too: something of the last one may still be there. A file that is missing or
    /// of no use does not say so.
    pub fn turn_on(&mut self) {
        self.is_on = true;
        if !self.joined.is_empty() || matches!(self.store.known(), Known::Contents(_)) {
            self.run();
        }
    }

    pub fn create(&mut self, name: &Hidden) {
        if let Err(error) = self.can_change() {
            if let Some(error) = error {
                self.join_error = Some(error);
            }
            return;
        }
        self.join_error = None;
        match self.new_name(name.reveal()) {
            Ok(name) => {
                self.add(Saved { name, code: InviteCode::generate() }, None);
                self.invited = self.chosen;
            }
            Err(error) => self.join_error = Some(error),
        }
    }

    /// `text` is an invitation or a bare code. The name in it is used if `name` is blank.
    pub fn join(&mut self, name: &Hidden, text: &Hidden) {
        if let Err(error) = self.can_change() {
            if let Some(error) = error {
                self.join_error = Some(error);
            }
            return;
        }
        self.join_error = None;
        let (its_name, code, inviter) = match read(text.reveal()) {
            Ok(read) => read,
            Err(error) => {
                self.join_error = Some(JoinError::Code(error.to_string()));
                return;
            }
        };
        let id = code.network_id();
        if self.is_joined(id) {
            self.choose(id);
            return;
        }
        let typed = Some(name.reveal()).filter(|name| !name.trim().is_empty());
        match self.new_name(typed.or(its_name.as_deref()).unwrap_or_default()) {
            Ok(name) => self.add(Saved { name, code }, inviter),
            Err(error) => self.join_error = Some(error),
        }
    }

    /// The name for one more network, if there can be one more.
    fn new_name(&self, typed: &str) -> Result<String, JoinError> {
        if self.joined.len() >= MOST_NETWORKS {
            return Err(JoinError::TooMany);
        }
        network_name(typed).map_err(JoinError::Name)
    }

    fn add(&mut self, saved: Saved, inviter: Option<Way>) {
        let id = saved.code.network_id();
        self.left.remove(&id);
        // Also if the file has had it before it was left: that says nothing about this time.
        let inviter = inviter.map(|way| Inviter { way, was_listed: false });
        self.joined.push(Joined { id, saved, inviter, in_file: false });
        self.chosen = Some(id);
        self.save();
        self.run();
    }

    /// If it is the one chosen, the one after it is from now on, or the last one.
    pub fn leave(&mut self, id: NetworkId, now: Instant) {
        let Some(at) = self.joined.iter().position(|one| one.id == id) else { return };
        if let Err(error) = self.can_change() {
            if let Some(error) = error {
                self.join_error = Some(error);
            }
            return;
        }
        self.join_error = None;
        self.joined.remove(at);
        self.left.insert(id);
        if self.chosen == Some(id) {
            let next = self.joined.get(at).or(self.joined.last());
            self.chosen = next.map(|one| one.id);
        }
        self.forget_others(now);
        self.save();
        self.run();
    }

    pub fn choose(&mut self, id: NetworkId) {
        if self.can_change().is_ok() && self.is_joined(id) && self.chosen != Some(id) {
            self.chosen = Some(id);
            self.save();
        }
    }

    pub fn invite_to(&mut self, id: NetworkId) {
        if self.is_joined(id) {
            self.invited = Some(id);
        }
    }

    pub fn close_invitation(&mut self) {
        self.invited = None;
    }

    pub fn clear_join_error(&mut self) {
        self.join_error = None;
    }

    /// Runs the node again if it has failed. If another copy of the app had the networks, it may
    /// have changed them since.
    pub fn retry(&mut self, now: Instant) {
        let Node::Failed(problem) = self.node else { return };
        if problem == NodeProblem::InUse {
            let loaded = self.store.load();
            self.take_in(loaded);
            self.forget_others(now);
        }
        self.run();
    }

    /// Whether the router is asked for a port. The node starts anew for it, but not where another
    /// copy of the app has the networks: that one may have changed them.
    pub fn set_port_mapping(&mut self, port_mapping: bool) {
        if self.port_mapping != port_mapping {
            self.port_mapping = port_mapping;
            if self.can_change().is_ok() && !self.joined.is_empty() {
                self.run();
            }
        }
    }

    pub fn set_own_name(&mut self, name: &str) {
        self.machines.set_own_name(name);
    }

    /// Takes in what the node says.
    pub fn node_said(&mut self, news: NodeNews, now: Instant) {
        match news {
            NodeNews::Started { peer } => {
                let (phase, looked_up) = (Phase::Starting, HashSet::new());
                self.node = Node::Running(Running { me: peer, phase, looked_up, way: None });
                self.holds_folder = true;
                if self.not_saved {
                    self.save_what_is_owed(now);
                }
                self.reload_names();
                self.names_changed(now, false);
            }
            NodeNews::Status(status) => self.follow(&status, now),
            NodeNews::Way(way) => {
                if let Node::Running(node) = &mut self.node {
                    node.way = way;
                }
            }
            // Unless there is no network, it is on its way back: it was started anew.
            NodeNews::Stopped => self.node_ended(Node::Starting, now),
            NodeNews::Failed(problem) => self.node_ended(Node::Failed(problem), now),
        }
    }

    /// For once the node runs: no other copy of the app has the networks now. One may have had them
    /// before and changed the file, which nothing is written over unread.
    fn save_what_is_owed(&mut self, now: Instant) {
        if !self.joined.is_empty() {
            let ids = |here: &Self| here.joined.iter().map(|one| one.id).collect::<Vec<_>>();
            let before = ids(self);
            let loaded = self.store.load();
            self.take_in(loaded);
            if ids(self) != before {
                self.forget_others(now);
                self.run();
            }
        }
        self.save();
    }

    fn follow(&mut self, status: &Status, now: Instant) {
        let Node::Running(node) = &mut self.node else { return };
        node.phase = status.node.phase;
        let looked_up = status.networks.iter().filter(|network| network.looked_up.is_some());
        node.looked_up = looked_up.map(|network| network.id).collect();
        for one in &mut self.joined {
            if let Some(network) = status.networks.iter().find(|network| network.id == one.id) {
                one.inviter.take_if(|inviter| inviter.is_done(network));
            }
        }
        let joined = |id| self.joined.iter().any(|one| one.id == id);
        self.machines.follow(&status.networks, joined, node.me, now);
        self.members.set(self.machines.members());
        self.names_changed(now, false);
    }

    fn node_ended(&mut self, node: Node, now: Instant) {
        self.node = if self.joined.is_empty() { Node::Off } else { node };
        self.holds_folder = false;
        self.machines.disconnect(now);
        self.members.set(Vec::new());
    }

    /// Takes in what a member says. After the node's end it can only be old, and then nobody is
    /// verified, so nobody is heard.
    pub fn member_said(&mut self, news: PeerNews) {
        self.machines.hear(news);
        self.names_changed(Instant::now(), false);
    }

    /// What a member is called now.
    pub fn name_of(&self, peer: PeerId) -> MachineName {
        self.machines.name_of(peer)
    }

    pub fn view(&self, sharing: bool, now: Instant) -> NetworkView {
        let order: Vec<_> = self.joined.iter().map(|one| one.id).collect();
        let name = |one: &Joined| NetworkName { id: one.id, name: one.saved.name.clone() };
        let invited = self.joined.iter().find(|one| Some(one.id) == self.invited);
        let way = match &self.node {
            Node::Running(node) => node.way.as_ref(),
            _ => None,
        };
        let invitation = invited.map(|Joined { id, saved: Saved { name, code }, .. }| Invitation {
            id: *id,
            name: name.clone(),
            text: text(name, code, way),
            code: Hidden::new(code.to_string()),
            way: way.map(way_text),
        });
        NetworkView {
            networks: self.joined.iter().map(name).collect(),
            chosen: self.chosen,
            node: self.node_state(),
            sharing,
            machines: self.machines.shown(&order, now),
            invitation,
            join_error: self.join_error.clone(),
        }
    }

    fn node_state(&self) -> NodeState {
        if self.joined.is_empty() {
            return NodeState::Off;
        }
        match &self.node {
            Node::Off => NodeState::Off,
            Node::Starting => NodeState::Starting,
            Node::Failed(problem) => NodeState::Failed(*problem),
            Node::Running(node) => match node.phase {
                Phase::Starting => NodeState::Looking,
                Phase::Online if self.chosen.is_some_and(|id| node.looked_up.contains(&id)) => {
                    NodeState::Online
                }
                Phase::Online => NodeState::Looking,
                Phase::NoConnection => NodeState::NoInternet,
            },
        }
    }

    pub fn notices(&self) -> impl Iterator<Item = Notice> + use<> {
        let path = self.not_saved.then(|| self.store.path().into());
        let not_saved = path.map(|path| Notice::NetworksNotSaved { path });
        let set_aside = self.set_aside.clone().map(|path| Notice::NetworksSetAside { path });
        not_saved.into_iter().chain(set_aside)
    }

    /// Takes what another copy has written into the names file, if it has changed it.
    fn reload_names(&mut self) {
        if !self.names.was_changed() {
            return;
        }
        let disk = self.names.reload();
        let joined: HashSet<_> = self.joined.iter().map(|one| one.id).collect();
        self.machines.merge_names(disk, |id| joined.contains(&id));
    }

    /// Whether this copy may write the names file: once the node has started and holds the folder,
    /// until another copy is said to have it. Leaving a network writes under the rule of the
    /// networks file.
    fn may_write_names(&self, leaving: bool) -> bool {
        if leaving { self.can_change().is_ok() } else { self.is_on && self.holds_folder }
    }

    /// Writes what the names file is owed, if that is due.
    pub fn save_names_if_due(&mut self, now: Instant) {
        let blocked = !self.may_write_names(false);
        let wanted = self.machines.names();
        self.names.save_if_due(wanted, now, blocked);
    }

    /// Writes what the names file still owes before the app ends.
    pub fn finish_names(&mut self, now: Instant) {
        let blocked = !self.may_write_names(false);
        let wanted = self.machines.names();
        self.names.finish(wanted, now, blocked);
    }

    fn names_changed(&mut self, now: Instant, leaving: bool) {
        let blocked = !self.may_write_names(leaving);
        let wanted = self.machines.names();
        self.names.update(wanted, now, blocked, leaving);
    }

    /// Not during first run, and not where another copy of the app has the networks: it would not
    /// hear of the change, and its own next one would be lost. First run is `Err(None)`; another
    /// copy with the node is `Err(Some(why))`.
    fn can_change(&self) -> Result<(), Option<JoinError>> {
        if !self.is_on {
            return Err(None);
        }
        if matches!(self.node, Node::Failed(NodeProblem::InUse)) {
            return Err(Some(JoinError::InUse));
        }
        Ok(())
    }

    fn is_joined(&self, id: NetworkId) -> bool {
        self.joined.iter().any(|one| one.id == id)
    }

    /// Takes in what was read, except for what was left here since. Of the networks that are here and
    /// not in the file, one that was in it has been left in another copy of the app, and goes. One
    /// that never was stays, for its code is nowhere else; and all stay if the file says nothing.
    fn take_in(&mut self, loaded: Loaded) {
        let mut chosen = None;
        match loaded {
            Loaded::Read(file) => {
                let read = |saved: Saved| {
                    let id = saved.code.network_id();
                    let here = self.joined.iter().find(|one| one.id == id);
                    let inviter = here.and_then(|here| here.inviter.clone());
                    Joined { id, saved, inviter, in_file: true }
                };
                let mut found: Vec<_> = file.networks.into_iter().map(read).collect();
                let is_found = |id| found.iter().any(|one| one.id == id);
                // What another copy has left as well is no longer this one's to take out. If it is
                // there again later, somebody has joined it.
                self.left.retain(|id| is_found(*id));
                self.joined.retain(|one| !one.in_file && !is_found(one.id));
                found.retain(|one| !self.left.contains(&one.id));
                self.not_saved = !self.left.is_empty() || !self.joined.is_empty();
                self.joined.splice(..0, found);
                chosen = file.chosen.filter(|id| self.is_joined(*id));
            }
            Loaded::Missing => self.is_in_no_file(),
            Loaded::SetAside { kept_as } => {
                self.set_aside = Some(kept_as);
                self.is_in_no_file();
            }
        }
        // The one that is looked at stays, if it is there.
        let here = self.chosen.filter(|id| self.is_joined(*id));
        self.chosen = here.or(chosen).or(self.joined.first().map(|one| one.id));
    }

    fn is_in_no_file(&mut self) {
        self.joined.iter_mut().for_each(|one| one.in_file = false);
        self.not_saved = !self.joined.is_empty();
    }

    /// Forgets what is about a network that this machine is not in any more.
    fn forget_others(&mut self, now: Instant) {
        let joined = |id| self.joined.iter().any(|one| one.id == id);
        self.invited = self.invited.filter(|id| joined(*id));
        self.machines.keep(joined, now);
        self.members.set(self.machines.members());
        self.names_changed(now, true);
    }

    /// The networks stay as they are here if this fails.
    fn save(&mut self) {
        let networks = self.joined.iter().map(|one| one.saved.clone()).collect();
        let saved = self.store.save(NetworksFile { chosen: self.chosen, networks });
        self.not_saved = saved.is_err();
        if saved.is_ok() {
            self.joined.iter_mut().for_each(|one| one.in_file = true);
            self.left.clear();
        }
    }

    /// Has the node be in the networks that there are now, or ends it if there are none.
    fn run(&mut self) {
        if !matches!(self.node, Node::Running(_)) {
            self.node = if self.joined.is_empty() { Node::Off } else { Node::Starting };
        }
        let network = |one: &Joined| Membership {
            code: one.saved.code.clone(),
            inviter: one.inviter.as_ref().map(|inviter| inviter.way.clone()),
        };
        self.control.run(self.joined.iter().map(network).collect(), self.port_mapping);
    }
}

/// The name in an invitation, if it has one, its code, and the way to who sent it. Errors count the
/// characters of all of `text`, for that is what whoever pasted it sees.
fn read(text: &str) -> Result<(Option<String>, InviteCode, Option<Way>), InviteError> {
    let (name, code, way) = split(text);
    match InviteCode::parse(code) {
        Ok(code) => Ok((name, code, way)),
        Err(InviteError::Character { position, found }) => {
            // It is a part of the text, and could stand there more than once.
            let at = code.as_ptr() as usize - text.as_ptr() as usize;
            let before = text[..at].chars().count();
            Err(InviteError::Character { position: before + position, found })
        }
        Err(error) => Err(error),
    }
}
