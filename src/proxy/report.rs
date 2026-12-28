//! Tells the core what becomes of a generation request, and never leaves one without an end.

use std::time::Instant;

use super::contract::{Asker, Event, EventKind, Figures, Outcome, RequestId, Server, Sink};

/// A request that was queued. Dropped without an end, it reports that it was cancelled: a
/// client that goes away has everything done for it dropped.
pub struct Report {
    id: RequestId,
    events: Sink,
    ended: bool,
}

impl Report {
    /// Reports that request `id` waits for its turn.
    pub fn queued(
        id: RequestId,
        events: Sink,
        model: String,
        asker: Asker,
        server: Server,
    ) -> Self {
        let report = Self { id, events, ended: false };
        report.send(EventKind::Queued { model, asker, server }, Instant::now());
        report
    }

    /// Reports that a stream to the member that it is with is open.
    pub fn reached(&self) {
        self.send(EventKind::Reached, Instant::now());
    }

    /// Reports that it has gone to another machine.
    pub fn moved(&self, server: Server) {
        self.send(EventKind::Moved { server }, Instant::now());
    }

    pub fn started(&self) {
        self.send(EventKind::Started, Instant::now());
    }

    pub fn progress(&self, tokens: u32, at: Instant) {
        self.send(EventKind::Progress { tokens }, at);
    }

    pub fn ended(mut self, outcome: Outcome, figures: Option<Figures>) {
        self.end(outcome, figures);
    }

    fn end(&mut self, outcome: Outcome, figures: Option<Figures>) {
        self.ended = true;
        self.send(EventKind::Ended { outcome, figures }, Instant::now());
    }

    fn send(&self, kind: EventKind, at: Instant) {
        (self.events)(Event { id: self.id, at, kind });
    }
}

impl Drop for Report {
    fn drop(&mut self) {
        if !self.ended {
            self.end(Outcome::Cancelled, None);
        }
    }
}
