use std::collections::BTreeSet;
use std::path::PathBuf;

use crate::backend::{expected_keys, run_checked, OpFailure, OpOutcome, RuleKey};
use crate::net::{validate_lan_subnet, LanSubnet, Subnet};
use crate::ports::{published_ports, tag, Proto};

type OwnedSnapshot = (Vec<UfwRule>, BTreeSet<RuleKey>, BTreeSet<RuleKey>);

pub struct UfwBackend {
    pub tool: PathBuf,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UfwAction {
    Allow,
    Deny,
    Reject,
    Limit,
}

impl UfwAction {
    fn as_str(self) -> &'static str {
        match self {
            UfwAction::Allow => "ALLOW",
            UfwAction::Deny => "DENY",
            UfwAction::Reject => "REJECT",
            UfwAction::Limit => "LIMIT",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum UfwSource {
    Any,
    Subnet(Subnet),
    Other(String),
}

impl UfwSource {
    fn covers(&self, inner: &Subnet) -> bool {
        match self {
            UfwSource::Any => true,
            UfwSource::Subnet(outer) => subnet_covers(*outer, *inner),
            UfwSource::Other(_) => false,
        }
    }
    fn same_as(&self, inner: &Subnet) -> bool {
        matches!(self, UfwSource::Subnet(outer) if outer == inner)
    }
}

fn subnet_covers(outer: Subnet, inner: Subnet) -> bool {
    if outer.prefix > inner.prefix {
        return false;
    }
    let mask = if outer.prefix == 0 {
        0
    } else {
        u32::MAX << (32 - u32::from(outer.prefix))
    };
    (u32::from(inner.network) & mask) == u32::from(outer.network)
}

#[derive(Clone, Debug)]
struct UfwRule {
    port: Option<u16>,
    proto: Option<Proto>,
    action: UfwAction,
    source: UfwSource,
    iface: Option<String>,
    tag: String,
    raw: String,
}

impl UfwRule {
    fn matches_port_proto(&self, port: u16, proto: Proto) -> bool {
        match (self.port, self.proto) {
            (None, None) => true,
            (Some(rule_port), Some(rule_proto)) => rule_port == port && rule_proto == proto,
            (None, Some(rule_proto)) => rule_proto == proto,
            (Some(rule_port), None) => rule_port == port,
        }
    }
    fn covers_key(&self, subnet: Subnet, port: u16, proto: Proto) -> bool {
        if self.iface.is_some() {
            return false;
        }
        self.matches_port_proto(port, proto) && self.source.covers(&subnet)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Verdict {
    Allow,
    Block,
    None,
}

fn evaluate(
    rules: &[UfwRule],
    subnet: Subnet,
    port: u16,
    proto: Proto,
) -> (Verdict, Option<&UfwRule>) {
    for rule in rules {
        if !rule.covers_key(subnet, port, proto) {
            continue;
        }
        return match rule.action {
            UfwAction::Allow => (Verdict::Allow, Some(rule)),
            UfwAction::Deny | UfwAction::Reject | UfwAction::Limit => (Verdict::Block, Some(rule)),
        };
    }
    (Verdict::None, None)
}

fn published_set(console: u32) -> BTreeSet<(u16, Proto)> {
    published_ports(console)
        .map(|ports| ports.into_iter().map(|p| (p.port, p.proto)).collect())
        .unwrap_or_default()
}

fn is_ours(rule: &UfwRule, console: u32, wanted_tag: &str) -> Option<RuleKey> {
    let ports = published_set(console);
    if rule.tag != wanted_tag
        || rule.action != UfwAction::Allow
        || rule.iface.is_some()
        || !ports.contains(&(rule.port?, rule.proto?))
    {
        return None;
    }
    let UfwSource::Subnet(subnet) = rule.source else {
        return None;
    };
    if validate_lan_subnet(subnet).is_err() {
        return None;
    }
    Some(RuleKey {
        subnet: subnet.to_string(),
        port: rule.port?,
        proto: rule.proto?,
    })
}

fn describe_key(key: &RuleKey) -> String {
    format!("{} {}/{}", key.subnet, key.port, key.proto)
}

fn format_failure(action: &str, key: &RuleKey, err: &str) -> String {
    format!("{action} {}: {err}", describe_key(key))
}

impl UfwBackend {
    fn list_rules(&self) -> Result<Vec<UfwRule>, String> {
        let out = run_checked(&self.tool, &["status", "numbered"], "ufw status numbered")?;
        Ok(parse_numbered(&out))
    }

    fn list_live_allows(&self) -> Result<BTreeSet<RuleKey>, String> {
        let out = run_checked(&self.tool, &["show", "raw"], "ufw show raw")?;
        Ok(parse_live_allows(&out))
    }

    fn live_for_console(&self, live: &BTreeSet<RuleKey>, console: u32) -> BTreeSet<RuleKey> {
        let ports = published_set(console);
        live.iter()
            .filter(|key| {
                ports.contains(&(key.port, key.proto))
                    && Subnet::parse(&key.subnet)
                        .ok()
                        .is_some_and(|s| validate_lan_subnet(s).is_ok())
            })
            .cloned()
            .collect()
    }

    fn delete_by_spec(&self, key: &RuleKey, rule_tag: &str) -> Result<(), String> {
        let port = key.port.to_string();
        run_checked(
            &self.tool,
            &[
                "--force",
                "delete",
                "allow",
                "from",
                &key.subnet,
                "to",
                "any",
                "port",
                &port,
                "proto",
                key.proto.as_str(),
                "comment",
                rule_tag,
            ],
            &format!("ufw delete {} {}/{}", key.subnet, key.port, key.proto),
        )
        .map(|_| ())
    }

    fn add_key(&self, key: &RuleKey, rule_tag: &str) -> Result<(), String> {
        let port = key.port.to_string();
        run_checked(
            &self.tool,
            &[
                "allow",
                "from",
                &key.subnet,
                "to",
                "any",
                "port",
                &port,
                "proto",
                key.proto.as_str(),
                "comment",
                rule_tag,
            ],
            &format!("ufw add {} {}/{}", key.subnet, key.port, key.proto),
        )
        .map(|_| ())
    }

    fn observed_ours(&self, console: u32, rule_tag: &str) -> Result<OwnedSnapshot, String> {
        let rules = self.list_rules()?;
        let mut ours = BTreeSet::new();
        for rule in &rules {
            if let Some(key) = is_ours(rule, console, rule_tag) {
                ours.insert(key);
            }
        }
        let live = self.live_for_console(&self.list_live_allows()?, console);
        Ok((rules, ours, live))
    }

    fn verify_added(&self, console: u32, rule_tag: &str, key: &RuleKey) -> Result<(), String> {
        let (rules, _, _) = self.observed_ours(console, rule_tag)?;
        let stored_present = rules
            .iter()
            .any(|rule| is_ours(rule, console, rule_tag).as_ref() == Some(key));
        let live_present = self.list_live_allows()?.contains(key);
        if !stored_present && !live_present {
            return Err(format!(
                "mutation was not observed in ufw stored or live rules for {}",
                describe_key(key)
            ));
        }
        if !stored_present {
            return Err(format!(
                "ufw live rules differ from stored rules: {} is active but not persisted",
                describe_key(key)
            ));
        }
        if !live_present {
            return Err(format!(
                "ufw live rules differ from stored rules: {} is persisted but not active",
                describe_key(key)
            ));
        }
        Ok(())
    }

    fn verify_deleted(&self, console: u32, rule_tag: &str, key: &RuleKey) -> Result<(), String> {
        let (rules, _, _) = self.observed_ours(console, rule_tag)?;
        let stored_present = rules
            .iter()
            .any(|rule| is_ours(rule, console, rule_tag).as_ref() == Some(key));
        let live_present = self.list_live_allows()?.contains(key);
        if stored_present {
            return Err(format!(
                "delete was not observed in ufw stored rules for {}",
                describe_key(key)
            ));
        }
        if live_present && !Self::other_allow_covers(&rules, console, rule_tag, key) {
            return Err(format!(
                "ufw live rules differ from stored rules: {} is still active after delete",
                describe_key(key)
            ));
        }
        Ok(())
    }

    fn check_ours_now(&self, console: u32, rule_tag: &str, key: &RuleKey) -> Result<bool, String> {
        let rules = self.list_rules()?;
        Ok(rules
            .iter()
            .any(|rule| is_ours(rule, console, rule_tag).as_ref() == Some(key)))
    }

    fn other_allow_covers(rules: &[UfwRule], console: u32, rule_tag: &str, key: &RuleKey) -> bool {
        let Some(subnet) = Subnet::parse(&key.subnet).ok() else {
            return false;
        };
        rules.iter().any(|rule| {
            is_ours(rule, console, rule_tag).is_none()
                && rule.action == UfwAction::Allow
                && rule.covers_key(subnet, key.port, key.proto)
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn rollback(
        &self,
        console: u32,
        rule_tag: &str,
        initial_ours: &BTreeSet<RuleKey>,
        initial_live: &BTreeSet<RuleKey>,
        applied_adds: &[RuleKey],
        applied_removes: &[RuleKey],
        cause: &str,
    ) -> OpFailure {
        let mut failures = Vec::new();
        for key in applied_adds.iter().rev() {
            let still_ours = self.check_ours_now(console, rule_tag, key).unwrap_or(true);
            if still_ours {
                if let Err(err) = self.delete_by_spec(key, rule_tag) {
                    failures.push(format_failure("could not remove", key, &err));
                }
            }
        }
        for key in applied_removes.iter().rev() {
            if let Err(err) = self.add_key(key, rule_tag) {
                failures.push(format_failure("could not restore", key, &err));
            }
        }
        match self.observed_ours(console, rule_tag) {
            Ok((_, final_ours, final_live)) => {
                if final_ours == *initial_ours && final_live == *initial_live {
                    OpFailure {
                        code: 1,
                        message: format!(
                            "failed to open console {console}: {cause}; rolled back (no changes remain)"
                        ),
                    }
                } else {
                    let mut diff = vec![format!("our tag '{rule_tag}'")];
                    let missing: Vec<String> = initial_ours
                        .difference(&final_ours)
                        .map(describe_key)
                        .collect();
                    let extra: Vec<String> = final_ours
                        .difference(initial_ours)
                        .map(describe_key)
                        .collect();
                    let live_missing: Vec<String> = initial_live
                        .difference(&final_live)
                        .map(describe_key)
                        .collect();
                    let live_extra: Vec<String> = final_live
                        .difference(initial_live)
                        .map(describe_key)
                        .collect();
                    if !missing.is_empty() {
                        diff.push(format!("missing stored rules: {}", missing.join(", ")));
                    }
                    if !extra.is_empty() {
                        diff.push(format!("extra stored rules: {}", extra.join(", ")));
                    }
                    if !live_missing.is_empty() {
                        diff.push(format!("missing live rules: {}", live_missing.join(", ")));
                    }
                    if !live_extra.is_empty() {
                        diff.push(format!("extra live rules: {}", live_extra.join(", ")));
                    }
                    if !failures.is_empty() {
                        diff.push(failures.join("; "));
                    }
                    OpFailure {
                        code: 4,
                        message: format!(
                            "failed to open console {console}: {cause}; rollback failed, partially applied rules remain (observed: {})",
                            diff.join("; ")
                        ),
                    }
                }
            }
            Err(err) => OpFailure {
                code: 4,
                message: format!(
                    "failed to open console {console}: {cause}; rollback could not be verified (observed state unavailable: {err}){}",
                    if failures.is_empty() {
                        String::new()
                    } else {
                        format!("; {}", failures.join("; "))
                    }
                ),
            },
        }
    }

    pub fn open(&self, console: u32, subnets: &[LanSubnet]) -> Result<OpOutcome, OpFailure> {
        let rule_tag = tag(console);
        let fail = |message: String| OpFailure {
            code: 1,
            message: format!("failed to open console {console}: {message}"),
        };
        let expected = expected_keys(console, subnets);
        let rules = self.list_rules().map_err(fail)?;
        let initial_live_all = self.list_live_allows().map_err(fail)?;
        let initial_live = self.live_for_console(&initial_live_all, console);
        let mut initial_ours = BTreeSet::new();
        let mut stale: BTreeSet<RuleKey> = BTreeSet::new();
        let mut foreign_tagged = Vec::new();
        for rule in &rules {
            if rule.tag == rule_tag {
                if let Some(key) = is_ours(rule, console, &rule_tag) {
                    initial_ours.insert(key.clone());
                    if !expected.contains(&key) {
                        stale.insert(key);
                    }
                } else {
                    foreign_tagged.push(rule.raw.clone());
                }
            }
        }
        // Refuse any user conflict before changing a single rule.
        let mut conflicts: Vec<String> = Vec::new();
        let mut satisfied: BTreeSet<RuleKey> = BTreeSet::new();
        let mut missing: Vec<RuleKey> = Vec::new();
        for key in &expected {
            let Some(subnet) = Subnet::parse(&key.subnet).ok() else {
                continue;
            };
            let (verdict, blocking) = evaluate(&rules, subnet, key.port, key.proto);
            let exact_user: Vec<&UfwRule> = rules
                .iter()
                .filter(|rule| {
                    rule.iface.is_none()
                        && rule.port == Some(key.port)
                        && rule.proto == Some(key.proto)
                        && rule.source.same_as(&subnet)
                        && is_ours(rule, console, &rule_tag).is_none()
                })
                .collect();
            let exact_ours = rules.iter().any(|rule| {
                rule.iface.is_none()
                    && rule.port == Some(key.port)
                    && rule.proto == Some(key.proto)
                    && rule.source.same_as(&subnet)
                    && is_ours(rule, console, &rule_tag).as_ref() == Some(key)
            });
            let exact_user_conflict = exact_user
                .iter()
                .find(|rule| rule.action != UfwAction::Allow);
            if let Some(rule) = exact_user_conflict {
                conflicts.push(format!(
                    "conflict with a user rule ({}): {}",
                    rule.action.as_str(),
                    rule.raw
                ));
                continue;
            }
            let exact_user_allow = exact_user
                .iter()
                .any(|rule| rule.action == UfwAction::Allow);
            let loopback_only = rules.iter().find(|rule| {
                rule.tag == rule_tag
                    && is_ours(rule, console, &rule_tag).is_none()
                    && rule.iface.is_some()
                    && rule.port == Some(key.port)
                    && rule.proto == Some(key.proto)
                    && rule.source.same_as(&subnet)
            });
            if let Some(rule) = loopback_only {
                conflicts.push(format!(
                    "conflict with a user rule (tagged rule only applies to interface '{}'): {}",
                    rule.iface.as_deref().unwrap_or("?"),
                    rule.raw
                ));
                continue;
            }
            if verdict == Verdict::Block {
                if let Some(rule) = blocking {
                    conflicts.push(format!(
                        "conflict with a user rule ({}): {}",
                        rule.action.as_str(),
                        rule.raw
                    ));
                }
                continue;
            }
            if exact_user_allow {
                satisfied.insert(key.clone());
                continue;
            }
            if exact_ours {
                continue;
            }
            missing.push(key.clone());
        }
        if !conflicts.is_empty() {
            return Err(OpFailure {
                code: 5,
                message: format!("failed to open console {console}: {}", conflicts.join("; ")),
            });
        }

        if missing.is_empty() && stale.is_empty() {
            return Ok(OpOutcome {
                added: 0,
                removed: 0,
                satisfied: satisfied.len(),
            });
        }

        let missing_set: BTreeSet<RuleKey> = missing.iter().cloned().collect();
        let mut applied_adds: Vec<RuleKey> = Vec::new();
        let mut applied_removes: Vec<RuleKey> = Vec::new();

        for key in &stale {
            match self.check_ours_now(console, &rule_tag, key) {
                Ok(true) => {}
                Ok(false) => continue,
                Err(err) => {
                    let cause = format!("cannot verify stale {}: {err}", describe_key(key));
                    return Err(self.rollback(
                        console,
                        &rule_tag,
                        &initial_ours,
                        &initial_live,
                        &applied_adds,
                        &applied_removes,
                        &cause,
                    ));
                }
            }
            if let Err(err) = self.delete_by_spec(key, &rule_tag) {
                let cause = format!("cannot remove stale {}: {err}", describe_key(key));
                return Err(self.rollback(
                    console,
                    &rule_tag,
                    &initial_ours,
                    &initial_live,
                    &applied_adds,
                    &applied_removes,
                    &cause,
                ));
            }
            applied_removes.push(key.clone());
            if let Err(err) = self.verify_deleted(console, &rule_tag, key) {
                let cause = format!("cannot remove stale {}: {err}", describe_key(key));
                return Err(self.rollback(
                    console,
                    &rule_tag,
                    &initial_ours,
                    &initial_live,
                    &applied_adds,
                    &applied_removes,
                    &cause,
                ));
            }
        }

        for key in &missing {
            match self.list_rules() {
                Ok(now) => {
                    let Some(subnet) = Subnet::parse(&key.subnet).ok() else {
                        continue;
                    };
                    if let Some(rule) = now.iter().find(|rule| {
                        rule.iface.is_none()
                            && rule.port == Some(key.port)
                            && rule.proto == Some(key.proto)
                            && rule.source.same_as(&subnet)
                            && is_ours(rule, console, &rule_tag).is_none()
                            && rule.action != UfwAction::Allow
                    }) {
                        let cause = format!(
                            "conflict with a user rule ({}): {}",
                            rule.action.as_str(),
                            rule.raw
                        );
                        return Err(self.rollback(
                            console,
                            &rule_tag,
                            &initial_ours,
                            &initial_live,
                            &applied_adds,
                            &applied_removes,
                            &cause,
                        ));
                    }
                    let exact_user_allow = now.iter().any(|rule| {
                        rule.iface.is_none()
                            && rule.port == Some(key.port)
                            && rule.proto == Some(key.proto)
                            && rule.source.same_as(&subnet)
                            && is_ours(rule, console, &rule_tag).is_none()
                            && rule.action == UfwAction::Allow
                    });
                    if exact_user_allow {
                        satisfied.insert(key.clone());
                        continue;
                    }
                    if let (Verdict::Block, Some(rule)) =
                        evaluate(&now, subnet, key.port, key.proto)
                    {
                        let cause = format!(
                            "conflict with a user rule ({}): {}",
                            rule.action.as_str(),
                            rule.raw
                        );
                        return Err(self.rollback(
                            console,
                            &rule_tag,
                            &initial_ours,
                            &initial_live,
                            &applied_adds,
                            &applied_removes,
                            &cause,
                        ));
                    }
                }
                Err(err) => {
                    let cause = format!("cannot re-check {}: {err}", describe_key(key));
                    return Err(self.rollback(
                        console,
                        &rule_tag,
                        &initial_ours,
                        &initial_live,
                        &applied_adds,
                        &applied_removes,
                        &cause,
                    ));
                }
            }
            if let Err(err) = self.add_key(key, &rule_tag) {
                let cause = format!("cannot add {}: {err}", describe_key(key));
                return Err(self.rollback(
                    console,
                    &rule_tag,
                    &initial_ours,
                    &initial_live,
                    &applied_adds,
                    &applied_removes,
                    &cause,
                ));
            }
            applied_adds.push(key.clone());
            if let Err(err) = self.verify_added(console, &rule_tag, key) {
                let cause = format!("cannot add {}: {err}", describe_key(key));
                return Err(self.rollback(
                    console,
                    &rule_tag,
                    &initial_ours,
                    &initial_live,
                    &applied_adds,
                    &applied_removes,
                    &cause,
                ));
            }
        }

        // Report from the observed final state, not from our intentions.
        let (final_rules, final_ours, final_live) =
            self.observed_ours(console, &rule_tag).map_err(|err| {
                self.rollback(
                    console,
                    &rule_tag,
                    &initial_ours,
                    &initial_live,
                    &applied_adds,
                    &applied_removes,
                    &format!("cannot verify final state: {err}"),
                )
            })?;
        let mut final_satisfied = BTreeSet::new();
        for key in &expected {
            let Some(subnet) = Subnet::parse(&key.subnet).ok() else {
                continue;
            };
            let (verdict, blocking) = evaluate(&final_rules, subnet, key.port, key.proto);
            if verdict == Verdict::Block {
                let rule = blocking.map(|rule| rule.raw.clone()).unwrap_or_default();
                let cause = format!("postcondition blocked by a user rule: {rule}");
                return Err(self.rollback(
                    console,
                    &rule_tag,
                    &initial_ours,
                    &initial_live,
                    &applied_adds,
                    &applied_removes,
                    &cause,
                ));
            }
            let exact_user_allow = final_rules.iter().any(|rule| {
                rule.iface.is_none()
                    && rule.port == Some(key.port)
                    && rule.proto == Some(key.proto)
                    && rule.source.same_as(&subnet)
                    && is_ours(rule, console, &rule_tag).is_none()
                    && rule.action == UfwAction::Allow
            });
            if exact_user_allow {
                final_satisfied.insert(key.clone());
            } else if !final_ours.contains(key) {
                let cause = format!("expected rule {} was not observed", describe_key(key));
                return Err(self.rollback(
                    console,
                    &rule_tag,
                    &initial_ours,
                    &initial_live,
                    &applied_adds,
                    &applied_removes,
                    &cause,
                ));
            }
        }
        if final_ours.iter().any(|key| !expected.contains(key)) {
            let cause = "stale tagged rules remain after open".to_string();
            return Err(self.rollback(
                console,
                &rule_tag,
                &initial_ours,
                &initial_live,
                &applied_adds,
                &applied_removes,
                &cause,
            ));
        }
        let added_observed = missing_set
            .iter()
            .filter(|key| final_ours.contains(*key))
            .count()
            + final_satisfied
                .iter()
                .filter(|key| missing_set.contains(*key))
                .count();
        let removed_observed = stale
            .iter()
            .filter(|key| !final_ours.contains(*key))
            .count();
        let _ = final_live;
        Ok(OpOutcome {
            added: added_observed,
            removed: removed_observed,
            satisfied: final_satisfied.len(),
        })
    }

    pub fn close(&self, console: u32) -> Result<OpOutcome, OpFailure> {
        let rule_tag = tag(console);
        let fail = |message: String| OpFailure {
            code: 1,
            message: format!("failed to close console {console}: {message}"),
        };
        let rules = self.list_rules().map_err(fail)?;
        let mut initial_ours = BTreeSet::new();
        for rule in &rules {
            if let Some(key) = is_ours(rule, console, &rule_tag) {
                initial_ours.insert(key);
            }
        }
        if initial_ours.is_empty() {
            return Ok(OpOutcome {
                added: 0,
                removed: 0,
                satisfied: 0,
            });
        }
        let mut failures = Vec::new();
        let mut attempted = Vec::new();
        for key in &initial_ours {
            match self.check_ours_now(console, &rule_tag, key) {
                Ok(true) => {}
                Ok(false) => continue,
                Err(err) => {
                    failures.push(format_failure("could not check", key, &err));
                    continue;
                }
            }
            attempted.push(key.clone());
            if let Err(err) = self.delete_by_spec(key, &rule_tag) {
                failures.push(format_failure("could not remove", key, &err));
                continue;
            }
            if let Err(err) = self.verify_deleted(console, &rule_tag, key) {
                failures.push(format_failure("could not remove", key, &err));
            }
        }
        let final_rules = self.list_rules().map_err(fail)?;
        let mut final_ours = BTreeSet::new();
        for rule in &final_rules {
            if let Some(key) = is_ours(rule, console, &rule_tag) {
                final_ours.insert(key);
            }
        }
        let live = match self.list_live_allows() {
            Ok(live) => Some(live),
            Err(err) => {
                failures.push(format!("could not verify live rules: {err}"));
                None
            }
        };
        let mut removed = 0usize;
        for key in &attempted {
            let stored_gone = !final_ours.contains(key);
            let other_allow = Self::other_allow_covers(&final_rules, console, &rule_tag, key);
            let live_gone = live
                .as_ref()
                .map(|live| !live.contains(key) || other_allow)
                .unwrap_or(false);
            if stored_gone && live_gone {
                removed += 1;
            } else if stored_gone && live.is_some() && !live_gone {
                failures.push(format!(
                    "live rule {} remains after delete",
                    describe_key(key)
                ));
            }
        }
        let remaining = final_ours.len();
        if remaining == 0 && failures.is_empty() {
            Ok(OpOutcome {
                added: 0,
                removed,
                satisfied: 0,
            })
        } else if removed > 0 {
            Err(OpFailure {
                code: 4,
                message: format!(
                    "partially closed console {console}: removed {removed} rule(s), {} rule(s) remain, failed {}: {}",
                    remaining,
                    failures.len(),
                    failures.join("; ")
                ),
            })
        } else {
            Err(OpFailure {
                code: 1,
                message: format!(
                    "failed to close console {console}: {} rule(s) remain: {}",
                    remaining,
                    failures.join("; ")
                ),
            })
        }
    }

    pub fn status(&self, console: u32, subnets: &[LanSubnet]) -> Result<&'static str, String> {
        let rule_tag = tag(console);
        let rules = self.list_rules()?;
        let expected = expected_keys(console, subnets);
        let live = self.live_for_console(&self.list_live_allows()?, console);
        let mut any_ours = false;
        let mut stale_ours = false;
        let mut foreign_tagged = false;
        let mut our_keys = BTreeSet::new();
        for rule in &rules {
            if rule.tag == rule_tag {
                match is_ours(rule, console, &rule_tag) {
                    Some(key) => {
                        any_ours = true;
                        our_keys.insert(key.clone());
                        if !expected.contains(&key) {
                            stale_ours = true;
                        }
                    }
                    None => foreign_tagged = true,
                }
            }
        }
        let mut allowed = 0usize;
        let mut blocked = false;
        for key in &expected {
            let Some(subnet) = Subnet::parse(&key.subnet).ok() else {
                continue;
            };
            match evaluate(&rules, subnet, key.port, key.proto) {
                (Verdict::Block, _) => blocked = true,
                (Verdict::Allow, _) => {
                    allowed += 1;
                }
                (Verdict::None, _) => {
                    if rules.iter().any(|rule| {
                        rule.tag == rule_tag
                            && is_ours(rule, console, &rule_tag).is_none()
                            && rule.iface.is_some()
                            && rule.port == Some(key.port)
                            && rule.proto == Some(key.proto)
                            && rule.source.same_as(&subnet)
                    }) {
                        blocked = true;
                    }
                }
            }
        }
        if blocked {
            return Ok("blocked");
        }
        let live_matches = expected
            .iter()
            .all(|key| allowed_key(&rules, key).is_some_and(|_| true) && live.contains(key))
            && live.iter().all(|key| expected.contains(key));
        if allowed == expected.len() && !stale_ours && !foreign_tagged && live_matches {
            return Ok("open");
        }
        let live_has_any = live.iter().any(|key| expected.contains(key));
        if allowed == 0 && !any_ours && !foreign_tagged && !live_has_any {
            return Ok("closed");
        }
        Ok("partial")
    }
}

fn allowed_key(rules: &[UfwRule], key: &RuleKey) -> Option<()> {
    let subnet = Subnet::parse(&key.subnet).ok()?;
    match evaluate(rules, subnet, key.port, key.proto).0 {
        Verdict::Allow => Some(()),
        _ => None,
    }
}

fn parse_numbered(text: &str) -> Vec<UfwRule> {
    let mut rules = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if !trimmed.starts_with('[') {
            continue;
        }
        let Some(close) = trimmed.find(']') else {
            continue;
        };
        if trimmed[1..close].trim().parse::<usize>().is_err() {
            continue;
        }
        let rest = trimmed[close + 1..].trim_start();
        let (body, comment) = match rest.find(" # ") {
            Some(idx) => (&rest[..idx], rest[idx + 3..].trim()),
            None => (rest, ""),
        };
        let tokens: Vec<&str> = body.split_whitespace().collect();
        if tokens.len() < 4 || tokens[0].contains("(v6)") {
            continue;
        }
        let (port, proto) = match tokens[0].split_once('/') {
            Some((port_raw, proto_raw)) => {
                let Ok(port) = port_raw.parse::<u16>() else {
                    continue;
                };
                let Some(proto) = Proto::parse(proto_raw) else {
                    continue;
                };
                (Some(port), Some(proto))
            }
            None => {
                if tokens[0] == "Anywhere" || tokens[0] == "any" {
                    (None, None)
                } else {
                    // Port ranges or services are foreign lines we never manage.
                    continue;
                }
            }
        };
        let mut action = None;
        let mut action_idx = None;
        for (idx, token) in tokens.iter().enumerate().skip(1) {
            let parsed = match *token {
                "ALLOW" => Some(UfwAction::Allow),
                "DENY" => Some(UfwAction::Deny),
                "REJECT" => Some(UfwAction::Reject),
                "LIMIT" => Some(UfwAction::Limit),
                _ => None,
            };
            if let Some(parsed) = parsed {
                action = Some(parsed);
                action_idx = Some(idx);
                break;
            }
        }
        let (Some(action), Some(idx)) = (action, action_idx) else {
            continue;
        };
        if tokens.get(idx + 1) != Some(&"IN") {
            continue;
        }
        let iface = tokens[..idx]
            .windows(2)
            .find(|pair| pair[0] == "on")
            .map(|pair| pair[1].to_string());
        let Some(source_raw) = tokens.get(idx + 2) else {
            continue;
        };
        if source_raw.contains("v6") {
            continue;
        }
        let source =
            if *source_raw == "Anywhere" || *source_raw == "any" || *source_raw == "0.0.0.0/0" {
                UfwSource::Any
            } else if let Ok(subnet) = Subnet::parse(source_raw) {
                UfwSource::Subnet(subnet)
            } else if let Ok(ip) = source_raw.parse() {
                UfwSource::Subnet(Subnet {
                    network: ip,
                    prefix: 32,
                })
            } else {
                UfwSource::Other((*source_raw).to_string())
            };
        rules.push(UfwRule {
            port,
            proto,
            action,
            source,
            iface,
            tag: comment.to_string(),
            raw: trimmed.to_string(),
        });
    }
    rules
}

fn parse_live_allows(text: &str) -> BTreeSet<RuleKey> {
    let mut out = BTreeSet::new();
    let mut in_chain = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("Chain ") {
            in_chain = trimmed.starts_with("Chain ufw-user-input");
            continue;
        }
        if trimmed.starts_with("IPV6") {
            in_chain = false;
            continue;
        }
        if !in_chain {
            continue;
        }
        let tokens: Vec<&str> = trimmed.split_whitespace().collect();
        if tokens.len() < 9 || tokens[0].parse::<u64>().is_err() {
            continue;
        }
        let target = tokens[2];
        if target != "ACCEPT" {
            continue;
        }
        let Some(proto) = Proto::parse(tokens[3]) else {
            continue;
        };
        let in_iface = tokens[5];
        if in_iface != "*" {
            continue;
        }
        let source = tokens[7];
        let Ok(subnet) = Subnet::parse(source) else {
            continue;
        };
        let Some(port) = tokens.iter().find_map(|token| {
            token
                .strip_prefix("dpt:")
                .and_then(|port| port.parse::<u16>().ok())
        }) else {
            continue;
        };
        out.insert(RuleKey {
            subnet: subnet.to_string(),
            port,
            proto,
        });
    }
    out
}
