//! The performer's event log: every event goes to the frame of the `tick` that ran it and to
//! the next percept (docs/performer.md section 4).

use thrum_gen_intent::{PerformerEvent, Reason};

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct EventLog {
    frame: Vec<PerformerEvent>,
    percept: Vec<PerformerEvent>,
}

impl EventLog {
    pub fn push(&mut self, e: PerformerEvent) {
        self.frame.push(e.clone());
        self.percept.push(e);
    }

    pub fn started(&mut self, id: &str) {
        self.push(PerformerEvent::Started { intention: id.to_string() });
    }

    pub fn finished(&mut self, id: &str) {
        self.push(PerformerEvent::Finished { intention: id.to_string() });
    }

    pub fn reached(&mut self, id: &str) {
        self.push(PerformerEvent::Reached { intention: id.to_string() });
    }

    pub fn interrupted(&mut self, id: &str, by: &str, exit: thrum_gen_intent::ExitMode) {
        self.push(PerformerEvent::Interrupted { intention: id.to_string(), by: by.to_string(), exit });
    }

    pub fn unserved(&mut self, id: &str, reasons: Vec<Reason>) {
        self.push(PerformerEvent::Unserved { intention: id.to_string(), reasons });
    }

    pub fn degraded(&mut self, id: &str, issues: Vec<Reason>) {
        if !issues.is_empty() {
            self.push(PerformerEvent::Degraded { intention: id.to_string(), issues });
        }
    }

    /// The events since the last call, for a `tick` result.
    pub fn take_frame(&mut self) -> Vec<PerformerEvent> {
        std::mem::take(&mut self.frame)
    }

    /// The events since the last call, for a percept.
    pub fn take_percept(&mut self) -> Vec<PerformerEvent> {
        std::mem::take(&mut self.percept)
    }
}
