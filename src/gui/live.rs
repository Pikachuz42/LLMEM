//! The dashboard projects one bounded observation, independent of the saved form.
use super::{config, server, Duration, Instant, Value};
use server::{DesktopPhase as Phase, DesktopRun, DesktopSnapshot, DesktopTarget};
use std::net::SocketAddr;

pub(super) const MAX_AGE: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Watch {
    generation: u64,
    pub selected: DesktopTarget,
    pub launch: Option<super::sys::ProcessIdentity>,
}

pub(super) struct Observation {
    pub watch: Watch,
    pub target: DesktopTarget,
    pub sampled: Instant,
    pub snapshot: DesktopSnapshot,
}

pub(super) struct Live {
    watch: Watch,
    last: Option<Observation>,
    loading_since: Option<Instant>,
}

impl Live {
    pub fn new(cfg: &Value) -> Self {
        Self {
            watch: Watch {
                generation: 0,
                selected: DesktopTarget::from_config(cfg),
                launch: None,
            },
            last: None,
            loading_since: None,
        }
    }

    pub fn watch(&self) -> Watch {
        self.watch.clone()
    }

    pub fn follow_launch(&mut self, run: &DesktopRun) {
        self.watch.selected = run.target().clone();
        self.watch.launch = Some(run.identity().clone());
        self.invalidate();
    }

    pub fn invalidate(&mut self) {
        self.watch.generation += 1;
        self.last = None;
        self.loading_since = None;
    }

    pub fn accept(&mut self, reply: Observation, now: Instant) -> bool {
        if reply.watch != self.watch
            || reply.sampled > now
            || now - reply.sampled >= MAX_AGE
            || self
                .last
                .as_ref()
                .is_some_and(|last| last.sampled >= reply.sampled)
        {
            return false;
        }
        if matches!(reply.snapshot.phase, Phase::Starting | Phase::Loading) {
            if self
                .last
                .as_ref()
                .is_none_or(|old| old.target != reply.target)
            {
                self.loading_since = None;
            }
            self.loading_since.get_or_insert(reply.sampled);
        } else {
            self.loading_since = None;
        }
        let launch = if reply.snapshot.watch_exited {
            None
        } else {
            reply
                .snapshot
                .watched_launch
                .clone()
                .or_else(|| self.watch.launch.clone())
        };
        if reply.target != self.watch.selected || launch != self.watch.launch {
            self.watch.selected = reply.target.clone();
            self.watch.launch = launch;
            self.watch.generation += 1;
        }
        self.last = Some(reply);
        true
    }

    /// External endpoints also stay pinned while occupied or unresolved. A setting is
    /// only allowed to redirect an idle watch, never a healthy or in-flight response.
    pub fn retarget_if_idle(&mut self, cfg: &Value, now: Instant) -> bool {
        let selected = DesktopTarget::from_config(cfg);
        let view = self.view(now);
        if selected != self.watch.selected
            && self.watch.launch.is_none()
            && view
                .snapshot
                .is_some_and(|s| s.watch_exited || (view.phase == Phase::Stopped && s.can_start))
        {
            self.watch.selected = selected;
            self.invalidate();
            return true;
        }
        false
    }

    pub fn view(&self, now: Instant) -> View<'_> {
        let fresh = self
            .last
            .as_ref()
            .filter(|last| now.saturating_duration_since(last.sampled) < MAX_AGE);
        View {
            phase: fresh.map_or(
                if self.last.is_some() {
                    Phase::Unavailable
                } else {
                    Phase::Checking
                },
                |last| last.snapshot.phase,
            ),
            snapshot: fresh.map(|last| &last.snapshot),
            target: self
                .last
                .as_ref()
                .map_or(&self.watch.selected, |last| &last.target),
            expired: self.last.is_some() && fresh.is_none(),
            elapsed: self
                .loading_since
                .map(|since| now.saturating_duration_since(since)),
        }
    }
}

pub(super) struct View<'a> {
    pub phase: Phase,
    pub snapshot: Option<&'a DesktopSnapshot>,
    pub target: &'a DesktopTarget,
    pub expired: bool,
    pub elapsed: Option<Duration>,
}

impl<'a> View<'a> {
    pub fn badge(&self) -> &'static str {
        match self.phase {
            Phase::Checking => "Checking",
            Phase::Stopped => "Stopped",
            Phase::Starting => "Starting",
            Phase::Loading => "Loading",
            Phase::Ready if self.snapshot.is_some_and(|s| s.owner.is_some()) => "Ready",
            Phase::Ready => "Ready · External",
            Phase::Unavailable => "Unavailable",
            Phase::Failed => "Failed",
        }
    }

    pub fn model(&self) -> &str {
        match self.phase {
            Phase::Ready | Phase::Loading => self
                .snapshot
                .and_then(|s| s.health.as_ref())
                .and_then(|h| h.model.as_deref())
                .unwrap_or("Unknown model"),
            _ => "No model ready",
        }
    }

    pub fn apis(&self) -> &'a [(SocketAddr, String)] {
        self.snapshot
            .filter(|_| self.phase == Phase::Ready)
            .map_or(&[], |s| s.apis.as_slice())
    }

    pub fn pending_pack(&self, cfg: &Value, selected: Option<Option<&str>>) -> Option<String> {
        let saved = config::s(cfg, "model_pack");
        let launch = self.snapshot.and_then(|s| s.launch_pack.as_deref());
        if launch.is_some() && super::library::same_pack(launch, selected?) {
            return None;
        }
        (!saved.is_empty()).then_some(saved)
    }
}
