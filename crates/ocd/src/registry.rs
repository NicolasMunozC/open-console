//! In-memory session registry: one profile per session, one session per
//! profile, library access (shared Play or exclusive Update), and
//! serialized two-phase operations per console. No I/O, no Podman.
//!
//! A dropped ticket fails closed: it never frees a profile that may still be
//! running. A dropped pick/start leaves `StartFailed` holding the profile; a
//! dropped switch or release leaves `StopFailed` holding the profile(s). Both
//! states are visible in the snapshot and only a successful `begin_release`
//! retry frees them. An explicit `confirm_failure` on pick/start means the
//! caller confirmed nothing is running and returns the console to idle; a
//! confirmed failed stop always keeps the reservation held.

use crate::config::Config;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LibraryAccess {
    Play,
    Update,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldProfile {
    pub profile: String,
    pub access: LibraryAccess,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionState {
    Idle,
    Starting(HeldProfile),
    Active(HeldProfile),
    Switching {
        old: HeldProfile,
        new: HeldProfile,
    },
    Stopping {
        held: Vec<HeldProfile>,
    },
    StopFailed {
        held: Vec<HeldProfile>,
    },
    StartFailed(HeldProfile),
    Blocked {
        held: Vec<HeldProfile>,
    },
    /// The daemon knows a container exists but could not read its profile
    /// status. Fail closed: the console is not idle and the library is
    /// treated as held until a release confirms the container is gone.
    Unknown,
}

impl SessionState {
    fn held_profiles(&self) -> Vec<HeldProfile> {
        match self {
            Self::Idle => Vec::new(),
            Self::Starting(held) | Self::Active(held) | Self::StartFailed(held) => {
                vec![held.clone()]
            }
            Self::Switching { old, new } => vec![old.clone(), new.clone()],
            Self::Stopping { held } | Self::StopFailed { held } | Self::Blocked { held } => {
                held.clone()
            }
            Self::Unknown => Vec::new(),
        }
    }

    fn is_in_flight(&self) -> bool {
        matches!(
            self,
            Self::Starting(_) | Self::Switching { .. } | Self::Stopping { .. }
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProfileState {
    Free,
    InUse {
        console: u32,
    },
    Conflict {
        consoles: Vec<u32>,
    },
    /// A console's status could not be read, so this profile might be held
    /// by that console even though no holder is known.
    Unknown {
        console: u32,
    },
    /// A saves import holds the profile for the duration of the copy.
    Importing,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileSnapshot {
    pub profile: String,
    pub state: ProfileState,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionSnapshot {
    pub console: u32,
    pub state: SessionState,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegistrySnapshot {
    pub profiles: Vec<ProfileSnapshot>,
    pub sessions: Vec<SessionSnapshot>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RegistryError {
    UnknownConsole { console: u32 },
    UnknownProfile { profile: String },
    ConsoleBusy { console: u32 },
    ConsoleNotIdle { console: u32 },
    ConsoleNotActive { console: u32 },
    ProfileInUse { profile: String, console: u32 },
    ProfileMayBeInUse { profile: String, console: u32 },
    ProfileImporting { profile: String },
    LibraryInUse { console: u32 },
    StaleOperation { console: u32 },
    ConsoleNotUnknown { console: u32 },
}

impl fmt::Display for RegistryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownConsole { console } => write!(f, "console {console} does not exist"),
            Self::UnknownProfile { profile } => write!(f, "profile '{profile}' does not exist"),
            Self::ConsoleBusy { console } => {
                write!(f, "console {console} is busy with another operation")
            }
            Self::ConsoleNotIdle { console } => write!(
                f,
                "console {console} already has a session; release it first"
            ),
            Self::ConsoleNotActive { console } => {
                write!(f, "console {console} has no active session")
            }
            Self::ProfileInUse { profile, console } => {
                write!(f, "profile '{profile}' is in use by console {console}")
            }
            Self::ProfileMayBeInUse { profile, console } => write!(
                f,
                "profile '{profile}' may be in use by console {console} (status unknown)"
            ),
            Self::ProfileImporting { profile } => {
                write!(f, "profile '{profile}' is already being imported")
            }
            Self::LibraryInUse { console } => {
                write!(f, "library is in use by console {console}")
            }
            Self::StaleOperation { console } => {
                write!(f, "operation on console {console} is no longer current")
            }
            Self::ConsoleNotUnknown { console } => {
                write!(f, "console {console} is not in an unknown state")
            }
        }
    }
}

impl std::error::Error for RegistryError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObservedSession {
    pub console: u32,
    pub profile: String,
    pub access: LibraryAccess,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum RebuildConflict {
    DuplicateConsole {
        console: u32,
    },
    UnknownConsole {
        console: u32,
        profile: String,
    },
    UnknownProfile {
        console: u32,
        profile: String,
    },
    DuplicateProfile {
        profile: String,
        consoles: Vec<u32>,
    },
    UpdateAlongsideOthers {
        console: u32,
        profile: String,
        others: Vec<u32>,
    },
    UnreadableConsole {
        console: u32,
    },
    InvalidLabel {
        label: String,
    },
    InvalidContainerLabels {
        console: u32,
        detail: String,
    },
}

impl fmt::Display for RebuildConflict {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DuplicateConsole { console } => {
                write!(f, "console {console} has more than one observed session")
            }
            Self::UnknownConsole { console, profile } => write!(
                f,
                "console {console} does not exist (observed profile '{profile}')"
            ),
            Self::UnknownProfile { console, profile } => write!(
                f,
                "profile '{profile}' does not exist (observed on console {console})"
            ),
            Self::DuplicateProfile { profile, consoles } => write!(
                f,
                "profile '{profile}' is observed on more than one console: {consoles:?}"
            ),
            Self::UpdateAlongsideOthers {
                console,
                profile,
                others,
            } => write!(
                f,
                "update session for profile '{profile}' on console {console} conflicts with console(s) {others:?}"
            ),
            Self::UnreadableConsole { console } => {
                write!(f, "console {console} status could not be read")
            }
            Self::InvalidLabel { label } => {
                write!(f, "console container has an invalid console label '{label}'")
            }
            Self::InvalidContainerLabels { console, detail } => {
                write!(f, "console {console} container labels are invalid: {detail}")
            }
        }
    }
}

struct Inner {
    profiles: BTreeSet<String>,
    consoles: BTreeSet<u32>,
    sessions: BTreeMap<u32, SessionState>,
    in_flight: BTreeMap<u32, u64>,
    imports: BTreeSet<String>,
    next_op: u64,
}

impl Inner {
    fn start_op(&mut self, console: u32) -> u64 {
        let op_id = self.next_op;
        self.next_op += 1;
        self.in_flight.insert(console, op_id);
        op_id
    }

    fn complete_op(&mut self, console: u32, op_id: u64) -> Result<(), RegistryError> {
        if self.in_flight.get(&console) == Some(&op_id) {
            self.in_flight.remove(&console);
            Ok(())
        } else {
            Err(RegistryError::StaleOperation { console })
        }
    }

    fn abandon_op(&mut self, console: u32, op_id: u64, failed: SessionState) {
        if self.in_flight.get(&console) == Some(&op_id) {
            self.in_flight.remove(&console);
            self.sessions.insert(console, failed);
        }
    }
}

#[derive(Clone)]
pub struct SessionRegistry {
    inner: Arc<Mutex<Inner>>,
}

impl SessionRegistry {
    pub fn new(config: &Config) -> Self {
        Self {
            inner: Arc::new(Mutex::new(Inner {
                profiles: config.profiles.iter().map(|p| p.id.clone()).collect(),
                consoles: config
                    .consoles
                    .iter()
                    .map(|console| console.index)
                    .collect(),
                sessions: BTreeMap::new(),
                in_flight: BTreeMap::new(),
                imports: BTreeSet::new(),
                next_op: 1,
            })),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Update the known profiles and consoles after a validated config
    /// reload. Sessions already in flight are preserved; removed consoles
    /// were validated as idle before this call.
    pub fn sync_catalog(&self, config: &Config) {
        let mut inner = self.lock();
        let consoles: BTreeSet<u32> = config.consoles.iter().map(|c| c.index).collect();
        let profiles: BTreeSet<String> = config.profiles.iter().map(|p| p.id.clone()).collect();
        inner.profiles = profiles.clone();
        inner.imports.retain(|profile| profiles.contains(profile));
        inner.consoles = consoles.clone();
        inner
            .sessions
            .retain(|console, _| consoles.contains(console));
    }

    pub fn snapshot(&self) -> RegistrySnapshot {
        let inner = self.lock();
        let mut holders: BTreeMap<String, BTreeSet<u32>> = BTreeMap::new();
        for (&console, state) in &inner.sessions {
            for held in state.held_profiles() {
                holders.entry(held.profile).or_default().insert(console);
            }
        }
        let unknown_consoles: Vec<u32> = inner
            .sessions
            .iter()
            .filter(|(_, state)| matches!(state, SessionState::Unknown))
            .map(|(console, _)| *console)
            .collect();
        let profiles = inner
            .profiles
            .iter()
            .map(|profile| {
                let state = if inner.imports.contains(profile) {
                    ProfileState::Importing
                } else {
                    match holders.get(profile) {
                        None if unknown_consoles.is_empty() => ProfileState::Free,
                        None if unknown_consoles.len() == 1 => ProfileState::Unknown {
                            console: unknown_consoles[0],
                        },
                        None => ProfileState::Conflict {
                            consoles: unknown_consoles.clone(),
                        },
                        Some(consoles) if consoles.len() == 1 => ProfileState::InUse {
                            console: *consoles.iter().next().expect("one console"),
                        },
                        Some(consoles) => ProfileState::Conflict {
                            consoles: consoles.iter().copied().collect(),
                        },
                    }
                };
                ProfileSnapshot {
                    profile: profile.clone(),
                    state,
                }
            })
            .collect();
        let mut consoles = inner.consoles.clone();
        consoles.extend(inner.sessions.keys().copied());
        let sessions = consoles
            .into_iter()
            .map(|console| SessionSnapshot {
                console,
                state: inner
                    .sessions
                    .get(&console)
                    .cloned()
                    .unwrap_or(SessionState::Idle),
            })
            .collect();
        RegistrySnapshot { profiles, sessions }
    }

    /// Reserve `profile` for a saves import. Refused while any console holds,
    /// may hold, or is acquiring the profile, or while another import holds it.
    pub fn begin_import(&self, profile: &str) -> Result<ImportTicket, RegistryError> {
        let mut inner = self.lock();
        if !inner.profiles.contains(profile) {
            return Err(RegistryError::UnknownProfile {
                profile: profile.to_string(),
            });
        }
        check_profile_available(&inner, profile, None)?;
        inner.imports.insert(profile.to_string());
        Ok(ImportTicket {
            registry: self.clone(),
            profile: profile.to_string(),
            armed: true,
        })
    }

    pub fn begin_pick(
        &self,
        console: u32,
        profile: &str,
        access: LibraryAccess,
    ) -> Result<PickTicket, RegistryError> {
        let mut inner = self.lock();
        if !inner.consoles.contains(&console) {
            return Err(RegistryError::UnknownConsole { console });
        }
        let state = inner
            .sessions
            .get(&console)
            .cloned()
            .unwrap_or(SessionState::Idle);
        if state.is_in_flight() {
            return Err(RegistryError::ConsoleBusy { console });
        }
        if !matches!(state, SessionState::Idle) {
            return Err(RegistryError::ConsoleNotIdle { console });
        }
        if !inner.profiles.contains(profile) {
            return Err(RegistryError::UnknownProfile {
                profile: profile.to_string(),
            });
        }
        check_profile_available(&inner, profile, None)?;
        check_access(&inner, console, access)?;
        let op_id = inner.start_op(console);
        inner.sessions.insert(
            console,
            SessionState::Starting(HeldProfile {
                profile: profile.to_string(),
                access,
            }),
        );
        Ok(PickTicket {
            registry: self.clone(),
            console,
            profile: profile.to_string(),
            access,
            op_id,
            armed: true,
        })
    }

    pub fn begin_switch(
        &self,
        console: u32,
        profile: &str,
        access: LibraryAccess,
    ) -> Result<SwitchTicket, RegistryError> {
        let mut inner = self.lock();
        if !inner.consoles.contains(&console) {
            return Err(RegistryError::UnknownConsole { console });
        }
        let state = inner
            .sessions
            .get(&console)
            .cloned()
            .unwrap_or(SessionState::Idle);
        if state.is_in_flight() {
            return Err(RegistryError::ConsoleBusy { console });
        }
        let old = match state {
            SessionState::Active(held) => held,
            _ => return Err(RegistryError::ConsoleNotActive { console }),
        };
        if !inner.profiles.contains(profile) {
            return Err(RegistryError::UnknownProfile {
                profile: profile.to_string(),
            });
        }
        check_profile_available(&inner, profile, Some(console))?;
        check_access(&inner, console, access)?;
        let new = HeldProfile {
            profile: profile.to_string(),
            access,
        };
        let op_id = inner.start_op(console);
        inner.sessions.insert(
            console,
            SessionState::Switching {
                old: old.clone(),
                new: new.clone(),
            },
        );
        Ok(SwitchTicket {
            registry: self.clone(),
            console,
            old,
            new,
            op_id,
            armed: true,
        })
    }

    pub fn begin_release(&self, console: u32) -> Result<ReleaseTicket, RegistryError> {
        let mut inner = self.lock();
        if !inner.consoles.contains(&console) && !inner.sessions.contains_key(&console) {
            return Err(RegistryError::UnknownConsole { console });
        }
        let state = inner
            .sessions
            .get(&console)
            .cloned()
            .unwrap_or(SessionState::Idle);
        if state.is_in_flight() {
            return Err(RegistryError::ConsoleBusy { console });
        }
        let (held, restore_unknown) = match state {
            SessionState::Active(held) => (vec![held], false),
            SessionState::StopFailed { held } => (held, false),
            SessionState::StartFailed(held) => (vec![held], false),
            SessionState::Blocked { held } => (held, false),
            SessionState::Unknown => (Vec::new(), true),
            SessionState::Idle => return Err(RegistryError::ConsoleNotActive { console }),
            SessionState::Starting(_)
            | SessionState::Switching { .. }
            | SessionState::Stopping { .. } => {
                return Err(RegistryError::ConsoleBusy { console });
            }
        };
        let op_id = inner.start_op(console);
        inner
            .sessions
            .insert(console, SessionState::Stopping { held: held.clone() });
        Ok(ReleaseTicket {
            registry: self.clone(),
            console,
            held,
            restore_unknown,
            op_id,
            armed: true,
        })
    }

    /// Replace the registry state with the sessions observed running after a
    /// daemon restart. Contradictory observations are not dropped: every
    /// involved console is put in a `Blocked` state that holds its profiles
    /// (and library access) so no conflicting pick can succeed. Returns the
    /// conflicts in deterministic order.
    ///
    /// Call this before serving requests (at daemon startup): it discards all
    /// in-flight reservations, and any ticket issued before the call becomes
    /// stale (`StaleOperation`).
    pub fn rebuild(&self, observed: Vec<ObservedSession>) -> Vec<RebuildConflict> {
        self.rebuild_with_unreadable(observed, Vec::new())
    }

    /// Like [`rebuild`](Self::rebuild), but consoles whose status could not be
    /// read are recorded as [`SessionState::Unknown`] instead of looking
    /// free. They stay blocked and hold the library until a release confirms
    /// their container is gone.
    pub fn rebuild_with_unreadable(
        &self,
        observed: Vec<ObservedSession>,
        unreadable: Vec<u32>,
    ) -> Vec<RebuildConflict> {
        self.rebuild_with_start_failed(observed, Vec::new(), unreadable)
    }

    /// Like [`rebuild_with_unreadable`](Self::rebuild_with_unreadable), but
    /// sessions reported as interrupted picks / dead profile sessions are
    /// restored as [`SessionState::StartFailed`] holding their profile.
    pub fn rebuild_with_start_failed(
        &self,
        observed: Vec<ObservedSession>,
        start_failed: Vec<ObservedSession>,
        unreadable: Vec<u32>,
    ) -> Vec<RebuildConflict> {
        let mut inner = self.lock();
        let mut unreadable = unreadable;
        unreadable.sort_unstable();
        unreadable.dedup();
        let mut start_failed = start_failed;
        start_failed.sort_by(|a, b| {
            (a.console, a.profile.as_str(), a.access).cmp(&(
                b.console,
                b.profile.as_str(),
                b.access,
            ))
        });
        let interrupted_consoles: BTreeSet<u32> =
            start_failed.iter().map(|obs| obs.console).collect();
        let mut all = observed;
        all.extend(start_failed);
        all.sort_by(|a, b| {
            (a.console, a.profile.as_str(), a.access).cmp(&(
                b.console,
                b.profile.as_str(),
                b.access,
            ))
        });
        inner.sessions.clear();
        inner.in_flight.clear();
        inner.imports.clear();

        let mut conflicts = Vec::new();
        let mut conflicted_consoles: BTreeSet<u32> = BTreeSet::new();

        let mut console_counts: BTreeMap<u32, usize> = BTreeMap::new();
        for obs in &all {
            *console_counts.entry(obs.console).or_insert(0) += 1;
        }
        for (&console, &count) in &console_counts {
            if count > 1 {
                conflicts.push(RebuildConflict::DuplicateConsole { console });
                conflicted_consoles.insert(console);
            }
        }

        for obs in &all {
            if !inner.consoles.contains(&obs.console) {
                conflicts.push(RebuildConflict::UnknownConsole {
                    console: obs.console,
                    profile: obs.profile.clone(),
                });
                conflicted_consoles.insert(obs.console);
            }
            if !inner.profiles.contains(&obs.profile) {
                conflicts.push(RebuildConflict::UnknownProfile {
                    console: obs.console,
                    profile: obs.profile.clone(),
                });
                conflicted_consoles.insert(obs.console);
            }
        }

        let mut profile_consoles: BTreeMap<&str, BTreeSet<u32>> = BTreeMap::new();
        for obs in &all {
            profile_consoles
                .entry(obs.profile.as_str())
                .or_default()
                .insert(obs.console);
        }
        for (profile, consoles) in &profile_consoles {
            if consoles.len() > 1 {
                let consoles_vec: Vec<u32> = consoles.iter().copied().collect();
                conflicts.push(RebuildConflict::DuplicateProfile {
                    profile: (*profile).to_string(),
                    consoles: consoles_vec.clone(),
                });
                conflicted_consoles.extend(consoles_vec);
            }
        }

        if all.len() > 1 {
            for (index, obs) in all.iter().enumerate() {
                if obs.access != LibraryAccess::Update {
                    continue;
                }
                let mut others = BTreeSet::new();
                for (other_index, other) in all.iter().enumerate() {
                    if other_index != index && other.console != obs.console {
                        others.insert(other.console);
                    }
                }
                if !others.is_empty() {
                    let others: Vec<u32> = others.into_iter().collect();
                    conflicts.push(RebuildConflict::UpdateAlongsideOthers {
                        console: obs.console,
                        profile: obs.profile.clone(),
                        others: others.clone(),
                    });
                    conflicted_consoles.insert(obs.console);
                    conflicted_consoles.extend(others);
                }
            }
        }

        let mut per_console: BTreeMap<u32, Vec<HeldProfile>> = BTreeMap::new();
        for obs in &all {
            let held = HeldProfile {
                profile: obs.profile.clone(),
                access: obs.access,
            };
            let entry = per_console.entry(obs.console).or_default();
            if !entry.contains(&held) {
                entry.push(held);
            }
        }
        for (console, mut held) in per_console {
            held.sort_by(|a, b| {
                (a.profile.as_str(), a.access).cmp(&(b.profile.as_str(), b.access))
            });
            if conflicted_consoles.contains(&console) || held.len() != 1 {
                inner
                    .sessions
                    .insert(console, SessionState::Blocked { held });
            } else if interrupted_consoles.contains(&console) {
                inner
                    .sessions
                    .insert(console, SessionState::StartFailed(held.remove(0)));
            } else {
                inner
                    .sessions
                    .insert(console, SessionState::Active(held.remove(0)));
            }
        }
        for &console in &unreadable {
            conflicts.push(RebuildConflict::UnreadableConsole { console });
            if inner.sessions.contains_key(&console) {
                // Both an observed session and an unreadable status for the
                // same console: keep it fail closed as Unknown.
                conflicts.push(RebuildConflict::DuplicateConsole { console });
            }
            inner.sessions.insert(console, SessionState::Unknown);
        }

        conflicts.sort();
        conflicts.dedup();
        conflicts
    }
    /// Resolve an `Unknown` console after a later, conclusive status read.
    /// `profile = None` means the console is conclusively idle; conflicts are
    /// refused and leave the console `Unknown` (fail closed).
    pub fn resolve_unknown(
        &self,
        console: u32,
        profile: Option<&str>,
        access: LibraryAccess,
    ) -> Result<(), RegistryError> {
        let mut inner = self.lock();
        if !inner.consoles.contains(&console) {
            return Err(RegistryError::UnknownConsole { console });
        }
        let state = inner
            .sessions
            .get(&console)
            .cloned()
            .unwrap_or(SessionState::Idle);
        if !matches!(state, SessionState::Unknown) {
            return Err(RegistryError::ConsoleNotUnknown { console });
        }
        match profile {
            None => {
                inner.sessions.remove(&console);
                Ok(())
            }
            Some(profile) => {
                if !inner.profiles.contains(profile) {
                    return Err(RegistryError::UnknownProfile {
                        profile: profile.to_string(),
                    });
                }
                check_profile_against_known(&inner, profile, Some(console))?;
                check_access_against_known(&inner, console, access)?;
                inner.sessions.insert(
                    console,
                    SessionState::Active(HeldProfile {
                        profile: profile.to_string(),
                        access,
                    }),
                );
                Ok(())
            }
        }
    }

    /// Map a conclusive status with a named profile that is not running
    /// (interrupted pick or dead profile session) to `StartFailed`, keeping
    /// the profile held until release. Works from `Unknown` and `Active`.
    pub fn apply_interrupted_pick(
        &self,
        console: u32,
        profile: &str,
        access: LibraryAccess,
    ) -> Result<(), RegistryError> {
        let mut inner = self.lock();
        if !inner.consoles.contains(&console) {
            return Err(RegistryError::UnknownConsole { console });
        }
        if !inner.profiles.contains(profile) {
            return Err(RegistryError::UnknownProfile {
                profile: profile.to_string(),
            });
        }
        let state = inner
            .sessions
            .get(&console)
            .cloned()
            .unwrap_or(SessionState::Idle);
        match state {
            SessionState::Unknown => {
                check_profile_against_known(&inner, profile, Some(console))?;
                check_access_against_known(&inner, console, access)?;
                inner.sessions.insert(
                    console,
                    SessionState::StartFailed(HeldProfile {
                        profile: profile.to_string(),
                        access,
                    }),
                );
                Ok(())
            }
            SessionState::Active(held) if held.profile == profile => {
                inner
                    .sessions
                    .insert(console, SessionState::StartFailed(held));
                Ok(())
            }
            SessionState::StartFailed(held) if held.profile == profile => Ok(()),
            _ => Err(RegistryError::ConsoleNotActive { console }),
        }
    }
}

fn check_profile_available(
    inner: &Inner,
    profile: &str,
    ignore_console: Option<u32>,
) -> Result<(), RegistryError> {
    if inner.imports.contains(profile) {
        return Err(RegistryError::ProfileImporting {
            profile: profile.to_string(),
        });
    }
    for (&console, state) in &inner.sessions {
        if Some(console) == ignore_console {
            continue;
        }
        if matches!(state, SessionState::Unknown) {
            return Err(RegistryError::ProfileMayBeInUse {
                profile: profile.to_string(),
                console,
            });
        }
    }
    for (&console, state) in &inner.sessions {
        if Some(console) == ignore_console {
            continue;
        }
        if state
            .held_profiles()
            .iter()
            .any(|held| held.profile == profile)
        {
            return Err(RegistryError::ProfileInUse {
                profile: profile.to_string(),
                console,
            });
        }
    }
    Ok(())
}

fn check_profile_against_known(
    inner: &Inner,
    profile: &str,
    ignore_console: Option<u32>,
) -> Result<(), RegistryError> {
    for (&console, state) in &inner.sessions {
        if Some(console) == ignore_console || matches!(state, SessionState::Unknown) {
            continue;
        }
        if state
            .held_profiles()
            .iter()
            .any(|held| held.profile == profile)
        {
            return Err(RegistryError::ProfileInUse {
                profile: profile.to_string(),
                console,
            });
        }
    }
    Ok(())
}

fn check_access_against_known(
    inner: &Inner,
    console: u32,
    access: LibraryAccess,
) -> Result<(), RegistryError> {
    match access {
        LibraryAccess::Update => {
            for (&other_console, state) in &inner.sessions {
                if other_console == console || matches!(state, SessionState::Unknown) {
                    continue;
                }
                if !state.held_profiles().is_empty() {
                    return Err(RegistryError::LibraryInUse {
                        console: other_console,
                    });
                }
            }
        }
        LibraryAccess::Play => {
            for (&other_console, state) in &inner.sessions {
                if other_console == console || matches!(state, SessionState::Unknown) {
                    continue;
                }
                if state
                    .held_profiles()
                    .iter()
                    .any(|held| held.access == LibraryAccess::Update)
                {
                    return Err(RegistryError::LibraryInUse {
                        console: other_console,
                    });
                }
            }
        }
    }
    Ok(())
}

fn check_access(inner: &Inner, console: u32, access: LibraryAccess) -> Result<(), RegistryError> {
    match access {
        LibraryAccess::Update => {
            for (&other_console, state) in &inner.sessions {
                if other_console == console {
                    continue;
                }
                if !state.held_profiles().is_empty() || matches!(state, SessionState::Unknown) {
                    return Err(RegistryError::LibraryInUse {
                        console: other_console,
                    });
                }
            }
        }
        LibraryAccess::Play => {
            for (&other_console, state) in &inner.sessions {
                if other_console == console {
                    continue;
                }
                if matches!(state, SessionState::Unknown)
                    || state
                        .held_profiles()
                        .iter()
                        .any(|held| held.access == LibraryAccess::Update)
                {
                    return Err(RegistryError::LibraryInUse {
                        console: other_console,
                    });
                }
            }
        }
    }
    Ok(())
}

pub struct ImportTicket {
    registry: SessionRegistry,
    profile: String,
    armed: bool,
}

impl Drop for ImportTicket {
    fn drop(&mut self) {
        if self.armed {
            self.registry.lock().imports.remove(&self.profile);
        }
    }
}

pub struct PickTicket {
    registry: SessionRegistry,
    console: u32,
    profile: String,
    access: LibraryAccess,
    op_id: u64,
    armed: bool,
}

impl PickTicket {
    pub fn confirm_success(mut self) -> Result<(), RegistryError> {
        let result =
            self.registry
                .finish_pick_success(self.console, &self.profile, self.access, self.op_id);
        self.armed = false;
        result
    }

    pub fn confirm_failure(mut self) -> Result<(), RegistryError> {
        let result = self.registry.finish_pick_failure(self.console, self.op_id);
        self.armed = false;
        result
    }
}

impl Drop for PickTicket {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let failed = SessionState::StartFailed(HeldProfile {
            profile: self.profile.clone(),
            access: self.access,
        });
        let mut inner = self.registry.lock();
        inner.abandon_op(self.console, self.op_id, failed);
    }
}

pub struct SwitchTicket {
    registry: SessionRegistry,
    console: u32,
    old: HeldProfile,
    new: HeldProfile,
    op_id: u64,
    armed: bool,
}

impl SwitchTicket {
    /// Confirm that the old profile stopped. The old profile is released and
    /// the new profile stays reserved while it starts.
    pub fn confirm_old_stopped(mut self) -> Result<StartTicket, RegistryError> {
        let result = self
            .registry
            .finish_old_stopped(self.console, self.new.clone(), self.op_id);
        self.armed = false;
        result
    }

    /// Confirm that stopping the old profile failed. The old profile stays
    /// reserved in `StopFailed`; the new profile was never started and is free.
    pub fn confirm_stop_failed(mut self) -> Result<(), RegistryError> {
        let result =
            self.registry
                .finish_switch_stop_failed(self.console, self.old.clone(), self.op_id);
        self.armed = false;
        result
    }
}

impl Drop for SwitchTicket {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let failed = SessionState::StopFailed {
            held: vec![self.old.clone()],
        };
        let mut inner = self.registry.lock();
        inner.abandon_op(self.console, self.op_id, failed);
    }
}

pub struct StartTicket {
    registry: SessionRegistry,
    console: u32,
    profile: String,
    access: LibraryAccess,
    op_id: u64,
    armed: bool,
}

impl StartTicket {
    pub fn confirm_success(mut self) -> Result<(), RegistryError> {
        let result = self.registry.finish_start_success(
            self.console,
            &self.profile,
            self.access,
            self.op_id,
        );
        self.armed = false;
        result
    }

    /// Confirm that the new profile failed to start cleanly (the old profile
    /// was already stopped and released). The console becomes idle.
    pub fn confirm_failure(mut self) -> Result<(), RegistryError> {
        let result = self.registry.finish_start_failure(self.console, self.op_id);
        self.armed = false;
        result
    }
}

impl Drop for StartTicket {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let failed = SessionState::StartFailed(HeldProfile {
            profile: self.profile.clone(),
            access: self.access,
        });
        let mut inner = self.registry.lock();
        inner.abandon_op(self.console, self.op_id, failed);
    }
}

pub struct ReleaseTicket {
    registry: SessionRegistry,
    console: u32,
    held: Vec<HeldProfile>,
    restore_unknown: bool,
    op_id: u64,
    armed: bool,
}

impl ReleaseTicket {
    pub fn confirm_success(mut self) -> Result<(), RegistryError> {
        let result = self
            .registry
            .finish_release_success(self.console, self.op_id);
        self.armed = false;
        result
    }

    /// Confirm that the stop failed. The reservation stays held in a visible
    /// `StopFailed` state from which release can be retried.
    pub fn confirm_failure(mut self) -> Result<(), RegistryError> {
        let result = self.registry.finish_release_failure(
            self.console,
            self.held.clone(),
            self.restore_unknown,
            self.op_id,
        );
        self.armed = false;
        result
    }
}

impl Drop for ReleaseTicket {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let failed = if self.restore_unknown {
            SessionState::Unknown
        } else {
            SessionState::StopFailed {
                held: self.held.clone(),
            }
        };
        let mut inner = self.registry.lock();
        inner.abandon_op(self.console, self.op_id, failed);
    }
}

impl SessionRegistry {
    fn finish_pick_success(
        &self,
        console: u32,
        profile: &str,
        access: LibraryAccess,
        op_id: u64,
    ) -> Result<(), RegistryError> {
        let mut inner = self.lock();
        inner.complete_op(console, op_id)?;
        inner.sessions.insert(
            console,
            SessionState::Active(HeldProfile {
                profile: profile.to_string(),
                access,
            }),
        );
        Ok(())
    }

    fn finish_pick_failure(&self, console: u32, op_id: u64) -> Result<(), RegistryError> {
        let mut inner = self.lock();
        inner.complete_op(console, op_id)?;
        inner.sessions.remove(&console);
        Ok(())
    }

    fn finish_old_stopped(
        &self,
        console: u32,
        new: HeldProfile,
        op_id: u64,
    ) -> Result<StartTicket, RegistryError> {
        let mut inner = self.lock();
        inner.complete_op(console, op_id)?;
        inner
            .sessions
            .insert(console, SessionState::Starting(new.clone()));
        let new_op_id = inner.start_op(console);
        Ok(StartTicket {
            registry: self.clone(),
            console,
            profile: new.profile,
            access: new.access,
            op_id: new_op_id,
            armed: true,
        })
    }

    fn finish_switch_stop_failed(
        &self,
        console: u32,
        old: HeldProfile,
        op_id: u64,
    ) -> Result<(), RegistryError> {
        let mut inner = self.lock();
        inner.complete_op(console, op_id)?;
        inner
            .sessions
            .insert(console, SessionState::StopFailed { held: vec![old] });
        Ok(())
    }

    fn finish_start_success(
        &self,
        console: u32,
        profile: &str,
        access: LibraryAccess,
        op_id: u64,
    ) -> Result<(), RegistryError> {
        let mut inner = self.lock();
        inner.complete_op(console, op_id)?;
        inner.sessions.insert(
            console,
            SessionState::Active(HeldProfile {
                profile: profile.to_string(),
                access,
            }),
        );
        Ok(())
    }

    fn finish_start_failure(&self, console: u32, op_id: u64) -> Result<(), RegistryError> {
        let mut inner = self.lock();
        inner.complete_op(console, op_id)?;
        inner.sessions.remove(&console);
        Ok(())
    }

    fn finish_release_success(&self, console: u32, op_id: u64) -> Result<(), RegistryError> {
        let mut inner = self.lock();
        inner.complete_op(console, op_id)?;
        inner.sessions.remove(&console);
        Ok(())
    }

    fn finish_release_failure(
        &self,
        console: u32,
        held: Vec<HeldProfile>,
        restore_unknown: bool,
        op_id: u64,
    ) -> Result<(), RegistryError> {
        let mut inner = self.lock();
        inner.complete_op(console, op_id)?;
        let state = if restore_unknown {
            SessionState::Unknown
        } else {
            SessionState::StopFailed { held }
        };
        inner.sessions.insert(console, state);
        Ok(())
    }
}
